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
import { Input, TextView, type RichNodeViewProps } from 'nsh/base';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  bodyTextStyle,
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../../products/maka/workbench/app/ui';

export interface MathBlockCallbacks {
  quoteFormula?: (source: string) => void;
}

export function createMathBlockView(callbacks?: MathBlockCallbacks) {
  return function MathBlockView(props: RichNodeViewProps) {
    const editing = signal(false);
    const focused = signal(false);
    const draft = signal('');
    let cancelled = false;
    const source = () =>
      typeof props.node.attrs.source === 'string' ? props.node.attrs.source : '';

    const activeTex = () => (editing() ? draft() : source()).trim();
    const previewMarkdown = () => {
      const tex = activeTex();
      return tex ? `$$\n${tex}\n$$` : '';
    };

    const openEditor = () => {
      cancelled = false;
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
      const unbindCancel = keymap.bind(
        'escape',
        () => {
          cancelled = true;
          editing.set(false);
        },
        { when: 'always', overFocused: true },
      );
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
            paddingVertical: 5,
            borderBottomWidth: lineWidth(),
            borderBottomColor: C.lineSoft,
            backgroundColor: C.chrome,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon name="calculator" size={12} color={C.accentText} />
            <Text style={{ ...captionTextStyle, color: C.text, fontWeight: fontWeights.medium }}>
              {tr('Math Formula')}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={Boolean(callbacks?.quoteFormula)}>
              <Button
                accessibilityLabel={tr('Quote formula to Agent')}
                onPress={() => callbacks?.quoteFormula?.(source())}
                style={{
                  paddingHorizontal: 7,
                  paddingVertical: 3,
                  borderRadius: radius(6),
                  backgroundColor: stateLayer('hover'),
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Quote')}</Text>
              </Button>
            </If>
            <Button
              focusable={editing() ? false : undefined}
              accessibilityLabel={editing() ? tr('Apply formula') : tr('Edit LaTeX source')}
              onPress={() => (editing() ? commit() : openEditor())}
              style={{
                paddingHorizontal: 7,
                paddingVertical: 3,
                borderRadius: radius(6),
                backgroundColor: editing() ? C.accent : stateLayer('hover'),
              }}
            >
              <Text
                style={{
                  ...captionTextStyle,
                  color: editing() ? C.onAccent : C.text,
                  fontWeight: fontWeights.medium,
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
              borderBottomWidth: lineWidth(),
              borderBottomColor: C.lineSoft,
              backgroundColor: C.surface,
              gap: 6,
            }}
          >
            <Input
              value={draft()}
              onChange={({ value }) => draft.set(value)}
              onSubmit={commit}
              onFocus={() => focused.set(true)}
              onBlur={() => {
                focused.set(false);
                if (cancelled) {
                  cancelled = false;
                  return;
                }
                commit();
              }}
              onKeyPress={({ key }) => {
                if (key === 'Escape') {
                  cancelled = true;
                  editing.set(false);
                }
              }}
              autoFocus
              multiline
              placeholder="\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}"
              style={{
                ...codeTextStyle,
                color: C.text,
                minHeight: 68,
                padding: 8,
                borderRadius: radius(6),
                borderWidth: lineWidth(),
                borderColor: C.line,
                backgroundColor: C.panel,
              }}
            />
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {tr(
                'Supports KaTeX / AMS LaTeX (fractions, roots, matrices, aligned, cases, Greek, integrals).',
              )}
            </Text>
          </View>
        </If>

        <View
          style={{
            paddingHorizontal: 14,
            paddingVertical: 12,
            alignItems: 'center',
            justifyContent: 'center',
            minHeight: 48,
          }}
        >
          <If
            when={previewMarkdown().length > 0}
            else={
              <Button onPress={openEditor} style={{ padding: 6 }}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Empty formula')}</Text>
              </Button>
            }
          >
            <TextView
              markdown={previewMarkdown()}
              style={{ width: '100%' }}
              styles={{
                root: { ...bodyTextStyle, color: C.text },
                paragraph: bodyTextStyle,
              }}
            />
          </If>
        </View>
      </View>
    );
  };
}
