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
  C,
  captionTextStyle,
  fontSizes,
  fontWeights,
  lineWidth,
  radius,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import type { OutlineHeading } from './markdownCodec';

export interface NotesOutlinePanelProps {
  readonly outline: () => readonly OutlineHeading[];
  readonly activeHeadingPos: () => number | null;
  readonly onJumpToHeading: (heading: OutlineHeading) => void;
  readonly onClose: () => void;
}

export function NotesOutlinePanel(props: NotesOutlinePanelProps) {
  return (
    <View
      style={{
        width: 210,
        flexShrink: 0,
        borderLeftWidth: lineWidth(),
        borderLeftColor: C.lineSoft,
        backgroundColor: C.chrome,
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
            fontSize: fontSizes.small,
            lineHeight: 16,
            fontWeight: fontWeights.semibold,
            color: C.muted,
          }}
        >
          {tr('Outline')}
        </Text>
        <Button
          accessibilityLabel={tr('Close')}
          onPress={props.onClose}
          style={{
            width: 22,
            height: 22,
            borderRadius: radius(5),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={12} color={C.muted} />
        </Button>
      </View>

      <Scroll style={{ flex: 1, minHeight: 0 }}>
        <If
          when={props.outline().length > 0}
          else={
            <Text style={{ ...captionTextStyle, color: C.muted, paddingHorizontal: 4 }}>—</Text>
          }
        >
          <View style={{ gap: 2 }}>
            <Each of={props.outline()} key={(h) => `${h.index}:${h.pos}:${h.text}`}>
              {(heading) => {
                const isActive = () => props.activeHeadingPos() === heading().pos;
                const indent = () => Math.max(0, Math.min(5, heading().level - 1)) * 10;
                return (
                  <Button
                    accessibilityLabel={heading().text}
                    onPress={() => props.onJumpToHeading(heading())}
                    style={{
                      minHeight: 26,
                      paddingLeft: 8 + indent(),
                      paddingRight: 8,
                      paddingVertical: 4,
                      borderRadius: radius(6),
                      backgroundColor: isActive() ? stateLayer('selected') : 'transparent',
                      justifyContent: 'center',
                    }}
                  >
                    <Text
                      style={[
                        {
                          ...captionTextStyle,
                          color: isActive()
                            ? C.accentText
                            : heading().level <= 2
                              ? C.text
                              : C.secondary,
                          fontWeight:
                            isActive() || heading().level === 1
                              ? fontWeights.medium
                              : fontWeights.regular,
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
