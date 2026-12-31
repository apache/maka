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

import { Scroll, Text, View } from 'nsh';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveButtonRecipe,
  resolveDividerColor,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { OutlineHeading } from './markdownCodec';

export interface NotesOutlinePanelProps {
  readonly outline: () => readonly OutlineHeading[];
  readonly activeHeadingPos: () => number | null;
  readonly onJumpToHeading: (heading: OutlineHeading) => void;
  readonly onClose: () => void;
}

export function NotesOutlinePanel(props: NotesOutlinePanelProps) {
  const theme = () => useResolvedTheme();
  const r = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
  const caption = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const selectedCanvasBtn = () =>
    resolveButtonRecipe(theme(), {
      emphasis: 'quiet',
      size: 'sm',
      surface: 'canvas',
      selected: true,
    });

  return (
    <View
      style={{
        width: 210,
        flexShrink: 0,
        borderLeftWidth: theme().geometry.lineWidth,
        borderLeftColor: resolveDividerColor(theme(), { surface: 'canvas' }),
        backgroundColor: theme().surfaces.canvas.background,
        paddingHorizontal: 10,
        paddingVertical: 10,
        gap: 8,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          paddingHorizontal: 4,
        }}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().surfaces.canvas.foregrounds.muted,
          }}
        >
          {tr('Outline')}
        </Text>
        <Button
          emphasis="quiet"
          surface="canvas"
          size="sm"
          accessibilityLabel={tr('Close')}
          onPress={props.onClose}
          style={{
            minHeight: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            width: 22,
            height: 22,
            borderRadius: r(5),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={12} color={theme().surfaces.canvas.foregrounds.muted} />
        </Button>
      </View>

      <Scroll style={{ flex: 1, minHeight: 0 }}>
        <If
          when={props.outline().length > 0}
          else={
            <Text
              style={{
                ...caption(),
                color: theme().surfaces.canvas.foregrounds.muted,
                paddingHorizontal: 4,
              }}
            >
              -
            </Text>
          }
        >
          <View style={{ gap: 2 }}>
            <Each of={props.outline()} key={(h) => `${h.index}:${h.pos}:${h.text}`}>
              {(heading) => {
                const isActive = () => props.activeHeadingPos() === heading().pos;
                const indent = () => Math.max(0, Math.min(5, heading().level - 1)) * 10;
                return (
                  <Button
                    emphasis="quiet"
                    surface="canvas"
                    size="sm"
                    selected={isActive()}
                    accessibilityLabel={heading().text}
                    onPress={() => props.onJumpToHeading(heading())}
                    style={{
                      minHeight: 26,
                      paddingLeft: 8 + indent(),
                      paddingRight: 8,
                      paddingVertical: 4,
                      borderRadius: r(6),
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'flex-start',
                    }}
                  >
                    <Text
                      style={[
                        {
                          ...caption(),
                          color: isActive()
                            ? selectedCanvasBtn().foregroundColor
                            : heading().level <= 2
                              ? theme().surfaces.canvas.foregrounds.text
                              : theme().surfaces.canvas.foregrounds.secondary,
                          fontWeight:
                            isActive() || heading().level === 1
                              ? FONT_WEIGHTS.medium
                              : FONT_WEIGHTS.regular,
                        },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {heading().text}
                    </Text>
                  </Button>
                );
              }}
            </Each>
          </View>
        </If>
      </Scroll>
    </View>
  );
}
