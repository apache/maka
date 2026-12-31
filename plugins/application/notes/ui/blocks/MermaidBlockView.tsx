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

import { effect, keymap, signal, Text, View } from 'nsh';
import { Editor, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import { MermaidView } from '../../../../../products/maka/workbench/app/MermaidView';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveButtonRecipe,
  useResolvedTheme,
} from '@maka-agent/ui';

export interface MermaidBlockCallbacks {
  quoteDiagram?: (source: string) => void;
}

export function createMermaidBlockView(callbacks?: MermaidBlockCallbacks) {
  return function MermaidBlockView(props: RichNodeViewProps) {
    const editing = signal(false);
    const focused = signal(false);
    const draft = signal('');

    const source = () =>
      typeof props.node.attrs.source === 'string' ? props.node.attrs.source : '';

    const openEditor = () => {
      focused.set(false);
      draft.set(source());
      editing.set(true);
    };

    const commit = () => {
      focused.set(false);
      props.updateAttributes({ source: draft() });
      editing.set(false);
    };

    effect(() => {
      if (!editing() || !focused()) return;
      const unbindSave = keymap.bind('mod+enter', () => commit(), {
        when: 'always',
        overFocused: true,
      });
      const unbindCancel = keymap.bind('escape', () => editing.set(false), {
        when: 'always',
        overFocused: true,
      });
      return () => {
        unbindSave();
        unbindCancel();
      };
    });

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: r(10),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.selected ? theme().colors.accent : theme().colors.lineSoft,
          backgroundColor: theme().surfaces.panel.background,
          overflow: 'hidden',
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            paddingHorizontal: 10,
            paddingVertical: 6,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.lineSoft,
            backgroundColor: theme().surfaces.group.background,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon name="children" size={12} color={theme().surfaces.group.foregrounds.accentText} />
            <Text
              style={{
                ...caption(),
                color: theme().surfaces.group.foregrounds.text,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Mermaid diagram')}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={Boolean(callbacks?.quoteDiagram)}>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Quote diagram to Agent')}
                onPress={() => callbacks?.quoteDiagram?.(source())}
                style={{
                  minHeight: 0,
                  height: 22,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.secondary }}>
                  {tr('Quote')}
                </Text>
              </Button>
            </If>
            <Button
              emphasis="quiet"
              surface="group"
              size="sm"
              selected={editing()}
              focusable={editing() ? false : undefined}
              accessibilityLabel={editing() ? tr('Apply diagram') : tr('Edit Mermaid source')}
              onPress={() => (editing() ? commit() : openEditor())}
              style={{
                minHeight: 0,
                height: 22,
                paddingHorizontal: 8,
                paddingVertical: 0,
                borderRadius: r(6),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text
                style={{
                  ...caption(),
                  color: editing()
                    ? resolveButtonRecipe(theme(), {
                        emphasis: 'quiet',
                        size: 'sm',
                        surface: 'group',
                        selected: true,
                      }).foregroundColor
                    : theme().surfaces.group.foregrounds.secondary,
                }}
              >
                {editing() ? tr('Done') : tr('Edit')}
              </Text>
            </Button>
          </View>
        </View>

        <If when={editing()}>
          <View
            style={{
              padding: 10,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
              backgroundColor: theme().surfaces.group.background,
            }}
          >
            <Editor
              language="markdown"
              softWrap
              value={draft()}
              onChange={({ value }) => draft.set(value)}
              onFocus={() => focused.set(true)}
              onBlur={() => focused.set(false)}
              style={{
                height: 140,
                borderRadius: r(8),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.panel.background,
                overflow: 'hidden',
              }}
            />
          </View>
        </If>

        <View style={{ padding: 12 }}>
          <MermaidView source={() => (editing() ? draft() : source())} />
        </View>
      </View>
    );
  };
}
