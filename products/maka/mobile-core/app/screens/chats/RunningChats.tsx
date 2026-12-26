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

import { fontScale, reduceMotion, safeAreaInsets, Scroll, Text, token, View } from 'nsh';
import { Dialog } from 'nsh/base';
import { hasLiquidGlass, type TabAccessoryPlacement } from 'nsh/mobile';
import { formatCount, formatRelativeTime, tr } from '../../locale';
import { runningChats, type ScopedSession } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  Button,
  glassContentPressStyle,
  glassSurfaceStyle,
  useLiquidGlass,
  GroupDivider,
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

export function RunningChatsAccessory(props: {
  placement: TabAccessoryPlacement;
  expanded: boolean;
  onExpand: () => void;
  onOpen: (item: ScopedSession) => void;
}) {
  const inline = () => props.placement === 'inline';
  const first = () => runningChats()[0];
  const multiple = () => runningChats().length > 1;
  const openFirst = () => {
    const item = first();
    if (item) props.onOpen(item);
  };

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
        accessibilityLabel={
          multiple()
            ? [tr('Running'), formatCount(runningChats().length), first()?.session.title].join(
                ' · ',
              )
            : [tr('Open Conversation'), first()?.session.title, first()?.hostName].join(' · ')
        }
        expanded={multiple() ? props.expanded : undefined}
        hasPopup={multiple() ? true : undefined}
        onPress={() => (multiple() ? props.onExpand() : openFirst())}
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
      <If when={multiple() && !inline()}>
        <Button
          testID="running-chat-open"
          accessibilityLabel={[tr('Open Conversation'), first()?.session.title].join(' · ')}
          onPress={openFirst}
          activeStyle={glassContentPressStyle()}
          style={{
            width: spacing.rowMinHeight,
            height: spacing.rowMinHeight,
            borderRadius: spacing.pillRadius,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="chevronRight" size={22} color={token('glass-accent')} />
        </Button>
      </If>
    </View>
  );
}

const rowHeight = 76;

export function RunningChatsSheet(props: {
  open: boolean;
  close: () => void;
  onClose: () => void;
  choose: (item: ScopedSession) => void;
}) {
  // UIKit adds the bottom safe area to a custom detent. Keep a large stop
  // for wrapped titles, Dynamic Type and lists longer than five chats.
  const compactHeight = () =>
    16 +
    spacing.rowMinHeight +
    12 +
    spacing.sectionGap +
    Math.min(5, Math.max(2, runningChats().length)) * rowHeight;
  return (
    <Dialog
      open={props.open}
      presentation="pageSheet"
      detents={[{ height: compactHeight() }, 'large']}
      grabber
      ios={{ zoomTransition: reduceMotion() ? undefined : 'running-chats-pill' }}
      animation={reduceMotion() ? 'none' : 'slide'}
      accessibilityLabel={tr('Running')}
      onOpenChange={({ open }) => {
        if (!open) props.close();
      }}
      onClose={props.onClose}
      style={{ flex: 1, backgroundColor: token('surface') }}
    >
      <RunningChatList close={props.close} choose={props.choose} />
    </Dialog>
  );
}

function RunningChatList(props: { close: () => void; choose: (item: ScopedSession) => void }) {
  const insets = safeAreaInsets();
  return (
    <View
      style={{
        flex: 1,
        paddingTop: Math.max(16, insets().top),
        paddingLeft: insets().left,
        paddingRight: insets().right,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          paddingHorizontal: spacing.pageX,
          paddingBottom: 12,
          flexShrink: 0,
        }}
      >
        <Text
          role="header"
          style={{ ...type.title2, color: token('foreground'), flexShrink: 1, minWidth: 0 }}
        >
          {tr('Running')}
        </Text>
        <RunningCount />
        <View style={{ flex: 1 }} />
        <Button
          bare
          accessibilityLabel={tr('Close')}
          onPress={props.close}
          activeStyle={useLiquidGlass() ? undefined : glassContentPressStyle()}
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
              <View>
                <RunningChatRow item={item()} choose={props.choose} />
                <If when={index() < runningChats().length - 1}>
                  <GroupDivider inset={58} />
                </If>
              </View>
            )}
          </Each>
        </InsetGroup>
      </Scroll>
    </View>
  );
}

function RunningChatRow(props: { item: ScopedSession; choose: (item: ScopedSession) => void }) {
  const session = () => props.item.session;
  const time = () => formatRelativeTime(session().updatedAt);
  const subagents = () => session().activity === 'idle' && session().hasActiveChildren;
  return (
    <Button
      accessibilityLabel={[
        session().title,
        props.item.hostName,
        subagents() ? tr('Subagents') : undefined,
        time(),
      ]
        .filter(Boolean)
        .join(' · ')}
      onPress={() => props.choose(props.item)}
      style={{
        minHeight: rowHeight,
        flexDirection: 'row',
        alignItems: 'center',
        paddingHorizontal: spacing.pageX,
        paddingVertical: 12,
        gap: 12,
      }}
    >
      <RunningMark />
      <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <Text
            style={{
              ...type.headline,
              flex: 1,
              minWidth: 0,
              color: token('foreground'),
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {session().title}
          </Text>
          <Text
            style={{
              ...type.caption,
              fontVariant: ['tabular-nums'],
              color: token('muted-foreground'),
            }}
          >
            {time()}
          </Text>
        </View>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Icon name="laptop" color={token('muted-foreground')} size={13} />
          <Text
            style={{
              ...type.footnote,
              flex: 1,
              minWidth: 0,
              color: token('muted-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {props.item.hostName}
          </Text>
          <If when={subagents()}>
            <Text style={{ ...type.caption, color: token('primary') }}>{tr('Subagents')}</Text>
          </If>
        </View>
      </View>
      <Icon name="chevronRight" color={token('tertiary-foreground')} size={16} />
    </Button>
  );
}
