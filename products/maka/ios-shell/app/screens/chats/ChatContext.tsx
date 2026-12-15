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

import { fontScale, Scroll, Text, token, View } from 'nsh';
import { MenuButton } from 'nsh/base';
import { hostStatusKind, hostStatusText } from '../../state/hostPool';
import { tr } from '../../locale';
import { spacing, type } from '../../theme/tokens';
import { Button, glassContentPressStyle, glassSurfaceStyle, Icon, StatusDot } from '../../ui';

export type ContextPin = {
  id: 'goal' | 'family' | 'sides';
  title: string;
  detail: string;
};

export function contextPageHeight(folded: boolean) {
  const lines = type.caption.lineHeight + (folded ? 0 : type.subheadline.lineHeight);
  return Math.max(spacing.rowMinHeight, Math.ceil(lines * fontScale()) + 10);
}

export function ChatContext(props: {
  rootId: string;
  subtitle: string;
  pins: readonly ContextPin[];
  folded: boolean;
  status: string | null;
  selected?: ContextPin['id'];
  onSelect: (id: ContextPin['id']) => void;
  onOpen: (id: string) => void;
}) {
  const height = () => contextPageHeight(props.folded);
  const multiple = () => props.pins.length > 1;
  const page = () =>
    Math.max(
      0,
      props.pins.findIndex((pin) => pin.id === props.selected),
    );
  // Restore by identity when the catalog changes or Dynamic Type resizes the pages.
  const layout = () => [height(), ...props.pins.map((pin) => pin.id)].join(':');
  return (
    <View
      style={{
        ...glassSurfaceStyle(spacing.panelRadius),
        width: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 14,
        gap: 10,
        paddingRight: multiple() ? 0 : 14,
      }}
    >
      <View accessibilityElementsHidden style={{ height: height() - 16, width: 3, gap: 2 }}>
        <Each of={props.pins} key={(pin) => pin.id}>
          {(_, index) => (
            <View
              style={{
                flex: 1,
                borderRadius: 2,
                backgroundColor: token(page() === index() ? 'glass-accent' : 'glass-slider-track'),
              }}
            />
          )}
        </Each>
      </View>
      <Each of={[layout()]} key={(key) => key}>
        {() => {
          const initialOffset = { y: page() * height() };
          return (
            <Scroll
              testID="chat-context-pages"
              pagingEnabled
              scrollable={multiple()}
              bounces={false}
              scrollsToTop={false}
              scrollbar={false}
              style={{ flex: 1, minWidth: 0, height: height() }}
              contentOffset={initialOffset}
              onScrollEnd={({ offset }) => {
                const pin = props.pins[Math.round(offset.y / height())];
                if (pin) props.onSelect(pin.id);
              }}
            >
              <Each of={props.pins} key={(pin) => pin.id}>
                {(pin) => (
                  <Button
                    testID={'chat-context-' + pin().id}
                    accessibilityLabel={[
                      pin().title,
                      pin().detail,
                      ...(props.status && props.status !== hostStatusText(props.rootId)
                        ? [props.status]
                        : []),
                      props.subtitle,
                      hostStatusText(props.rootId),
                    ].join(' · ')}
                    onPress={() => props.onOpen(pin().id)}
                    style={{
                      height: height(),
                      justifyContent: 'center',
                      alignItems: 'stretch',
                      flexDirection: 'column',
                    }}
                    activeStyle={glassContentPressStyle()}
                  >
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      <Text
                        style={{
                          ...type.caption,
                          color: token('glass-accent'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                          flexShrink: 1,
                        }}
                      >
                        {pin().title}
                      </Text>
                      <StatusDot kind={hostStatusKind(props.rootId)} size={6} />
                      <Text
                        style={{
                          ...type.caption,
                          color: token('glass-muted'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                          flex: 1,
                          minWidth: 0,
                        }}
                      >
                        {props.status ?? (props.folded ? pin().detail : props.subtitle)}
                      </Text>
                    </View>
                    <If when={!props.folded}>
                      <Text
                        testID={'chat-context-label-' + pin().id}
                        style={{
                          ...type.subheadline,
                          color: token('glass-foreground'),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {pin().detail}
                      </Text>
                    </If>
                  </Button>
                )}
              </Each>
            </Scroll>
          );
        }}
      </Each>
      <If when={multiple()}>
        <MenuButton
          accessibilityLabel={tr('Context')}
          items={props.pins.map((pin) => ({ id: pin.id, label: pin.title }))}
          onSelect={({ id }) => props.onOpen(id)}
        >
          <View
            style={{
              width: spacing.rowMinHeight,
              height: height(),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="pin" size={20} color={token('glass-accent')} />
          </View>
        </MenuButton>
      </If>
    </View>
  );
}
