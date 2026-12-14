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
  C,
  captionTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../../products/maka/workbench/app/ui';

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

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: radius(10),
          borderWidth: lineWidth(),
          borderColor: props.selected ? C.accent : C.lineSoft,
          backgroundColor: C.panel,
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
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            backgroundColor: C.chrome,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon name="children" size={12} color={C.accentText} />
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Mermaid Diagram')}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={Boolean(callbacks?.quoteDiagram)}>
              <Button
                accessibilityLabel={tr('Quote diagram to Agent')}
                onPress={() => callbacks?.quoteDiagram?.(source())}
                style={{
                  height: 22,
                  paddingHorizontal: 8,
                  borderRadius: radius(6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Quote')}</Text>
              </Button>
            </If>
            <Button
              focusable={editing() ? false : undefined}
              accessibilityLabel={editing() ? tr('Apply diagram') : tr('Edit Mermaid source')}
              onPress={() => (editing() ? commit() : openEditor())}
              style={{
                height: 22,
                paddingHorizontal: 8,
                borderRadius: radius(6),
                backgroundColor: editing() ? stateLayer('selected') : 'transparent',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text style={{ ...captionTextStyle, color: editing() ? C.accentText : C.secondary }}>
                {editing() ? tr('Done') : tr('Edit')}
              </Text>
            </Button>
          </View>
        </View>

        <If when={editing()}>
          <View
            style={{
              padding: 10,
              borderBottomWidth: lineWidth(),
              borderBottomColor: C.lineSoft,
              backgroundColor: C.card,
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
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.panel,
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
