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
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveButtonRecipe,
  useResolvedTheme,
} from '@maka-agent/ui';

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

    const theme = () => useResolvedTheme();
    const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
    const caption = () => ({
      fontSize: FONT_SIZES.secondary,
      lineHeight: theme().terminal ? 16 : 20,
    });
    const body = () => ({
      fontSize: FONT_SIZES.body,
      lineHeight: theme().terminal ? 16 : 24,
    });
    const primaryBtn = () =>
      resolveButtonRecipe(theme(), { emphasis: 'primary', size: 'sm', surface: 'group' });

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
            paddingVertical: 5,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.lineSoft,
            backgroundColor: theme().surfaces.group.background,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon
              name="calculator"
              size={12}
              color={theme().surfaces.group.foregrounds.accentText}
            />
            <Text
              style={{
                ...caption(),
                color: theme().surfaces.group.foregrounds.text,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Math Formula')}
            </Text>
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <If when={Boolean(callbacks?.quoteFormula)}>
              <Button
                emphasis="subtle"
                surface="group"
                size="sm"
                accessibilityLabel={tr('Quote formula to Agent')}
                onPress={() => callbacks?.quoteFormula?.(source())}
                style={{
                  minHeight: 0,
                  paddingHorizontal: 7,
                  paddingVertical: 3,
                  borderRadius: r(6),
                }}
              >
                <Text
                  style={{ ...caption(), color: theme().surfaces.group.foregrounds.accentText }}
                >
                  {tr('Quote')}
                </Text>
              </Button>
            </If>
            <Button
              emphasis={editing() ? 'primary' : 'subtle'}
              surface="group"
              size="sm"
              focusable={editing() ? false : undefined}
              accessibilityLabel={editing() ? tr('Apply formula') : tr('Edit LaTeX source')}
              onPress={() => (editing() ? commit() : openEditor())}
              style={{
                minHeight: 0,
                paddingHorizontal: 7,
                paddingVertical: 3,
                borderRadius: r(6),
              }}
            >
              <Text
                style={{
                  ...caption(),
                  color: editing()
                    ? primaryBtn().foregroundColor
                    : theme().surfaces.group.foregrounds.text,
                  fontWeight: FONT_WEIGHTS.medium,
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
                fontFamily: 'monospace',
                fontSize: FONT_SIZES.secondary,
                lineHeight: theme().terminal ? 16 : 20,
                color: theme().surfaces.panel.foregrounds.text,
                minHeight: 68,
                padding: 8,
                borderRadius: r(6),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.line,
                backgroundColor: theme().surfaces.panel.background,
              }}
            />
            <Text style={{ ...caption(), color: theme().surfaces.group.foregrounds.muted }}>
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
              <Button
                emphasis="quiet"
                surface="panel"
                size="sm"
                onPress={openEditor}
                style={{ minHeight: 0, padding: 6 }}
              >
                <Text style={{ ...caption(), color: theme().surfaces.panel.foregrounds.muted }}>
                  {tr('Empty formula')}
                </Text>
              </Button>
            }
          >
            <TextView
              markdown={previewMarkdown()}
              style={{ width: '100%' }}
              styles={{
                root: { ...body(), color: theme().surfaces.panel.foregrounds.text },
                paragraph: body(),
              }}
            />
          </If>
        </View>
      </View>
    );
  };
}
