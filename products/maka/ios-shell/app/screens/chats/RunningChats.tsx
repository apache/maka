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

import { fontScale, reduceMotion, safeAreaInsets, Scroll, signal, Text, token, View } from 'nsh';
import { Dialog } from 'nsh/base';
import { hasLiquidGlass, type TabAccessoryPlacement } from 'nsh/mobile';
import { formatCount, tr } from '../../locale';
import { runningChats, type ScopedSession } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  Button,
  glassContentPressStyle,
  glassSurfaceStyle,
  GroupRow,
  Icon,
  IconBadge,
  InsetGroup,
  StatusDot,
} from '../../ui';

function RunningMark() {
  return (
    <View style={{ flexShrink: 0 }}>
      <IconBadge
        name="chat"
        size={30}
        iconSize={20}
        background={token('primary-tint')}
        color={token('primary')}
      />
      <View style={{ position: 'absolute', right: 2, bottom: 2 }}>
        <StatusDot kind="working" size={7} />
      </View>
    </View>
  );
}

function RunningCount() {
  return (
    <View
      style={{
        flexShrink: 0,
        borderRadius: spacing.pillRadius,
        backgroundColor: token('primary-tint'),
        paddingHorizontal: 7,
        paddingVertical: 2,
      }}
    >
      <Text
        maxFontSizeMultiplier={1.5}
        style={{ ...type.caption, color: token('primary'), numberOfLines: 1 }}
      >
        {formatCount(runningChats().length)}
      </Text>
    </View>
  );
}

const title = () => tr('Running in loaded chats');

export function RunningChatsAccessory(props: {
  placement: TabAccessoryPlacement;
  onOpen: (item: ScopedSession) => void;
}) {
  const open = signal(false);
  const inline = () => props.placement === 'inline';
  const first = () => runningChats()[0];
  const multiple = () => runningChats().length > 1;
  // A push hides the zoom source. Finish the return to it before navigating.
  let destination: ScopedSession | undefined;
  const close = () => open.set(false);

  return (
    <View
      sharedElement="running-chats-pill"
      testID="running-chats"
      style={{
        ...(hasLiquidGlass ? {} : glassSurfaceStyle(spacing.panelRadius)),
        width: '100%',
        height: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        paddingHorizontal: inline() ? 12 : 8,
      }}
    >
      <Button
        accessibilityLabel={[
          first()?.session.title,
          title(),
          formatCount(runningChats().length),
        ].join(' · ')}
        expanded={open()}
        hasPopup
        onPress={() => open.set(true)}
        activeStyle={glassContentPressStyle()}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: spacing.rowMinHeight,
          alignSelf: 'stretch',
          flexDirection: 'row',
          alignItems: 'center',
          borderRadius: spacing.panelRadius,
          gap: 8,
        }}
      >
        <If when={inline()} else={<RunningMark />}>
          <StatusDot kind="working" />
        </If>
        <View style={{ flex: 1, minWidth: 0 }}>
          <Text
            maxFontSizeMultiplier={1.6}
            style={{
              ...type.subheadlineMedium,
              color: token('glass-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {first()?.session.title}
          </Text>
          <If when={!inline() && fontScale() <= 1.2}>
            <Text
              maxFontSizeMultiplier={1.2}
              style={{
                ...type.caption,
                color: token('glass-muted'),
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {multiple()
                ? tr('Running') + ' · ' + formatCount(runningChats().length)
                : first()?.hostName}
            </Text>
          </If>
        </View>
        <If when={multiple() && (inline() || fontScale() > 1.2)}>
          <RunningCount />
        </If>
      </Button>
      <If when={!inline()}>
        <Button
          testID="running-chat-open"
          accessibilityLabel={[tr('Open Conversation'), first()?.session.title].join(' · ')}
          onPress={() => {
            const item = first();
            if (item) props.onOpen(item);
          }}
          activeStyle={glassContentPressStyle()}
          style={{
            width: spacing.rowMinHeight,
            height: spacing.rowMinHeight,
            borderRadius: spacing.pillRadius,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="returnToReading" size={22} color={token('glass-accent')} />
        </Button>
      </If>
      <Dialog
        open={open()}
        presentation="fullScreen"
        ios={{ zoomTransition: 'running-chats-pill' }}
        closeOnSwipe
        animation={reduceMotion() ? 'none' : 'fade'}
        accessibilityLabel={title()}
        onOpenChange={({ open }) => {
          if (!open) close();
        }}
        onClose={() => {
          const item = destination;
          destination = undefined;
          if (item) props.onOpen(item);
        }}
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
      >
        <RunningChatList
          close={close}
          choose={(item) => {
            destination = item;
            close();
          }}
        />
      </Dialog>
    </View>
  );
}

function RunningChatList(props: { close: () => void; choose: (item: ScopedSession) => void }) {
  const insets = safeAreaInsets();
  return (
    <View
      style={{
        flex: 1,
        paddingTop: insets().top,
        paddingLeft: insets().left,
        paddingRight: insets().right,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 12,
          padding: spacing.pageX,
        }}
      >
        <Text
          role="header"
          style={{ ...type.title2, color: token('foreground'), flex: 1, minWidth: 0 }}
        >
          {title()}
        </Text>
        <RunningCount />
        <Button
          bare
          accessibilityLabel={tr('Close')}
          onPress={props.close}
          activeStyle={hasLiquidGlass ? undefined : glassContentPressStyle()}
          style={{
            ...glassSurfaceStyle(22, { interactive: true }),
            width: spacing.rowMinHeight,
            height: spacing.rowMinHeight,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="close" size={20} color={token('glass-foreground')} />
        </Button>
      </View>
      <Scroll
        testID="running-chat-list"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ paddingBottom: insets().bottom }}
      >
        <InsetGroup elevated>
          <Each of={runningChats()} key={(item) => item.key}>
            {(item, index) => (
              <GroupRow
                leading={<RunningMark />}
                title={item().session.title}
                subtitle={
                  item().session.activity === 'idle'
                    ? item().hostName + ' · ' + tr('Subagents')
                    : item().hostName
                }
                divider={index() < runningChats().length - 1}
                chevron
                onPress={() => props.choose(item())}
              />
            )}
          </Each>
        </InsetGroup>
      </Scroll>
    </View>
  );
}
