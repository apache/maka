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

import { cleanup, effect, Image, signal, Text, View } from 'nsh';
import { Input, type RichNodeViewProps } from 'nsh/base';
import { host as nativeHost } from 'maka/host';
import { Icon } from '../../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../../products/maka/workbench/app/locale';
import {
  Button,
  C,
  captionTextStyle,
  codeTextStyle,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../../products/maka/workbench/app/ui';
import { renderLatexToSvg } from '../latexMath';

export interface MathBlockCallbacks {
  quoteFormula?: (source: string) => void;
}

export function createMathBlockView(callbacks?: MathBlockCallbacks) {
  return function MathBlockView(props: RichNodeViewProps) {
    const editing = signal(false);
    const draft = signal('');
    const rendered = signal<{ uri: string; width: number; height: number } | null>(null);
    const renderError = signal<string | null>(null);
    const source = () =>
      typeof props.node.attrs.source === 'string' ? props.node.attrs.source : '';

    let alive = true;
    let seq = 0;
    cleanup(() => {
      alive = false;
      ++seq;
    });

    effect(() => {
      const tex = (editing() ? draft() : source()).trim();
      const color = C.text;
      const ticket = ++seq;
      if (!tex) {
        rendered.set(null);
        renderError.set(null);
        return;
      }
      try {
        const { svg, width, height } = renderLatexToSvg(tex, { fontSize: 20, color });
        renderError.set(null);
        const diagramImage = (
          nativeHost as unknown as { diagramImage?: (s: string) => Promise<string> }
        ).diagramImage;
        if (typeof diagramImage === 'function') {
          void diagramImage(svg)
            .then((uri) => {
              if (alive && ticket === seq) rendered.set({ uri, width, height });
            })
            .catch(() => {
              if (alive && ticket === seq) {
                const dataUri = `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
                rendered.set({ uri: dataUri, width, height });
              }
            });
        } else {
          const dataUri = `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
          rendered.set({ uri: dataUri, width, height });
        }
      } catch (reason) {
        rendered.set(null);
        renderError.set(reason instanceof Error ? reason.message : String(reason));
      }
    });

    const openEditor = () => {
      draft.set(source());
      editing.set(true);
    };

    const commit = () => {
      props.updateAttributes({ source: draft() });
      editing.set(false);
    };

    return (
      <View
        style={{
          marginVertical: 8,
          borderRadius: radius(10),
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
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
              accessibilityLabel={editing() ? tr('Apply formula') : tr('Edit LaTeX source')}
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
            <Input
              multiline
              value={draft()}
              onChange={({ value }) => {
                draft.set(value);
                props.updateAttributes({ source: value });
              }}
              placeholder="\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}"
              style={{
                ...codeTextStyle,
                minHeight: 72,
                padding: 8,
                borderRadius: radius(8),
                backgroundColor: C.panel,
                color: C.text,
              }}
            />
          </View>
        </If>

        <View
          style={{
            padding: 14,
            alignItems: 'center',
            justifyContent: 'center',
            minHeight: 48,
          }}
        >
          <If
            when={rendered() !== null}
            else={
              <Text style={{ ...codeTextStyle, color: renderError() ? C.danger : C.muted }}>
                {renderError() ?? (source().trim() || tr('Empty formula'))}
              </Text>
            }
          >
            <Image
              src={rendered()!.uri}
              style={{
                width: rendered()!.width,
                height: rendered()!.height,
                maxWidth: '100%',
              }}
            />
          </If>
        </View>
      </View>
    );
  };
}
