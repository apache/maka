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

import { fontScale, safeAreaInsets, Scroll, signal, Text, token, View, windowSize } from 'nsh';
import { Sheet } from 'nsh/base';
import { formatCount, tr } from '../../locale';
import { runningChats, type ScopedSession } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, GroupRow, Icon, InsetGroup, StatusDot } from '../../ui';
import { SheetHeader, sheetInsets } from '../../ui/SheetHeader';

export function RunningChats(props: {
  bottom: number;
  onHeight: (height: number) => void;
  onOpen: (item: ScopedSession) => void;
}) {
  const insets = safeAreaInsets();
  const layout = sheetInsets();
  const open = signal(false);
  const title = () => tr('Running in loaded chats');
  const count = () => formatCount(runningChats().length);
  const first = () => runningChats()[0]?.session.title;
  const close = () => open.set(false);

  return (
    <View
      onLayout={({ bounds }) => props.onHeight(bounds.size.height)}
      style={{
        position: 'absolute',
        bottom: props.bottom,
        left: Math.max(spacing.pageX, insets().left),
        right: Math.max(spacing.pageX, insets().right),
      }}
    >
      <Button
        testID="running-chats"
        accessibilityLabel={[first(), title(), count()].join(' · ')}
        onPress={() => open.set(true)}
        activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
        style={{
          ...glassSurfaceStyle(spacing.panelRadius, { interactive: true }),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          paddingHorizontal: spacing.pageX,
          paddingVertical: 10,
          minHeight: spacing.rowMinHeight,
        }}
      >
        <StatusDot kind="working" />
        <Text
          style={{
            ...type.subheadlineMedium,
            flex: 1,
            minWidth: 0,
            color: token('glass-foreground'),
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {first()}
        </Text>
        <If when={windowSize().width >= 360 * fontScale()}>
          <Text
            style={{
              ...type.footnote,
              maxWidth: '30%',
              numberOfLines: 1,
              textOverflow: 'ellipsis',
              color: token('glass-muted'),
            }}
          >
            {tr('Running')}
          </Text>
        </If>
        <Text
          style={{ ...type.subheadlineMedium, numberOfLines: 1, color: token('glass-foreground') }}
        >
          {count()}
        </Text>
        <Icon name="more" size={18} color={token('glass-foreground')} />
      </Button>
      <Sheet
        open={open()}
        accessibilityLabel={title()}
        detents={['large']}
        closeOnSwipe
        onOpenChange={({ open }) => {
          if (!open) close();
        }}
        backdropStyle={{ backgroundColor: token('scrim') }}
        popupStyle={{
          ...layout.extraGutters(),
          backgroundColor: token('grouped-bg'),
          borderTopLeftRadius: spacing.panelRadius,
          borderTopRightRadius: spacing.panelRadius,
          borderCurve: 'continuous',
          paddingTop: 4,
        }}
      >
        <SheetHeader title={title()} action={tr('Done')} onPress={close} />
        <Scroll
          testID="running-chat-list"
          style={{ flex: 1, minHeight: 0 }}
          contentStyle={{ paddingBottom: layout.bottomPadding() }}
        >
          <InsetGroup elevated>
            <Each of={runningChats()} key={(item) => item.key}>
              {(item, index) => (
                <GroupRow
                  title={item().session.title}
                  subtitle={
                    item().session.activity === 'idle'
                      ? item().hostName + ' · ' + tr('Subagents')
                      : item().hostName
                  }
                  divider={index() < runningChats().length - 1}
                  chevron
                  onPress={() => {
                    const target = item();
                    close();
                    props.onOpen(target);
                  }}
                />
              )}
            </Each>
          </InsetGroup>
        </Scroll>
      </Sheet>
    </View>
  );
}
