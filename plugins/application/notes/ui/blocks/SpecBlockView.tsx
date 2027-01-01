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
import { SpecView } from '../../../../../products/maka/workbench/app/SpecView';
import { Button, FONT_SIZES, Tooltip, lookRadius, useResolvedTheme } from '@maka-agent/ui';

export interface SpecBlockCallbacks {
  quoteSpec?: (source: string) => void;
}

export function createSpecBlockView(callbacks?: SpecBlockCallbacks) {
  return function SpecBlockViewInner(props: RichNodeViewProps) {
    const editing = signal(false);
    const focused = signal(false);
    const draft = signal('');
    const source = () =>
      typeof props.node.attrs.source === 'string' ? props.node.attrs.source : '{}';

    const toggleEdit = () => {
      focused.set(false);
      if (editing()) {
        props.updateAttributes({ source: draft() });
        editing.set(false);
      } else {
        draft.set(source());
        editing.set(true);
      }
    };

    effect(() => {
      if (!editing() || !focused()) return;
      const unbindSave = keymap.bind('mod+enter', () => toggleEdit(), {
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
          borderRadius: r(12),
          borderWidth: props.selected ? theme().geometry.lineWidth : 0,
          borderColor: props.selected ? theme().colors.accent : 'transparent',
          position: 'relative',
        }}
      >
        <If
          when={editing()}
          else={
            <View style={{ gap: 4 }}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-end',
                  gap: 2,
                }}
              >
                <If when={Boolean(callbacks?.quoteSpec)}>
                  <Button
                    emphasis="quiet"
                    surface="panel"
                    size="sm"
                    accessibilityLabel={tr('Quote to Session')}
                    tooltip={<Tooltip content={tr('Quote')} />}
                    onPress={() => callbacks?.quoteSpec?.(source())}
                    style={{
                      minHeight: 0,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      width: 22,
                      height: 22,
                      borderRadius: r(6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon
                      name="ask"
                      size={12}
                      color={theme().surfaces.panel.foregrounds.accentText}
                    />
                  </Button>
                </If>
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={tr('Edit spec JSON')}
                  tooltip={<Tooltip content={tr('Edit spec JSON')} />}
                  onPress={toggleEdit}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 22,
                    height: 22,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="edit" size={12} color={theme().surfaces.panel.foregrounds.muted} />
                </Button>
                <Button
                  emphasis="quiet"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={tr('Remove spec block')}
                  onPress={() => props.deleteNode()}
                  style={{
                    minHeight: 0,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    width: 22,
                    height: 22,
                    borderRadius: r(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="trash" size={12} color={theme().surfaces.panel.foregrounds.muted} />
                </Button>
              </View>
              <SpecView source={source} />
            </View>
          }
        >
          <View
            style={{
              borderRadius: r(12),
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
              backgroundColor: theme().surfaces.group.background,
              padding: 10,
              gap: 8,
            }}
          >
            <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 6 }}>
              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Apply spec JSON')}
                onPress={toggleEdit}
                style={{
                  minHeight: 0,
                  height: 26,
                  paddingHorizontal: 10,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 4,
                }}
              >
                <Icon
                  name="check"
                  size={13}
                  color={theme().surfaces.group.foregrounds.accentText}
                />
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.text }}>
                  {tr('Apply')}
                </Text>
              </Button>
              <Button
                emphasis="quiet"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Cancel spec edit')}
                onPress={() => editing.set(false)}
                style={{
                  minHeight: 0,
                  height: 26,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: r(6),
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
                  {tr('Cancel')}
                </Text>
              </Button>
            </View>
            <Editor
              language="json"
              softWrap
              value={draft()}
              onChange={({ value }) => draft.set(value)}
              onFocus={() => focused.set(true)}
              onBlur={() => focused.set(false)}
              style={{
                height: 180,
                backgroundColor: theme().surfaces.panel.background,
                borderRadius: r(8),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                overflow: 'hidden',
              }}
            />
          </View>
        </If>
      </View>
    );
  };
}

export const SpecBlockView = createSpecBlockView();
