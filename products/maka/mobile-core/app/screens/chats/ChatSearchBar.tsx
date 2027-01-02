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

import {
  announce,
  cleanup,
  computed,
  effect,
  type InputRef,
  keymap,
  lifecycle,
  platform,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { Input } from 'nsh/base';
import { formatCount, tr } from '../../locale';
import {
  canMoveSearch,
  createChatSearch,
  type SearchHit,
  type SearchRow,
} from '../../state/chatSearch';
import { hapticSelection } from '../../state/preferences';
import { spacing, type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, Icon } from '../../ui';

export function matchLabel(hit: SearchHit | null, hasEarlier: boolean) {
  return hit
    ? tr('Match {position} of {total}', {
        position: formatCount(hit.position),
        total: formatCount(hit.total),
      })
    : hasEarlier
      ? tr('No matches yet')
      : tr('No matches');
}

export function ChatSearchBar(props: {
  keyScope: (focused: boolean) => 'always' | 'notEditing' | undefined;
  active: boolean;
  rows: readonly SearchRow[];
  hasEarlier: boolean;
  busy: boolean;
  failed: boolean;
  offline: boolean;
  onEarlier: (signal: AbortSignal) => void;
  hit: SearchHit | null;
  onMatch: (hit: SearchHit | null) => void;
  onJump: (index: number) => void;
  onClose: () => void;
}) {
  let pages: AbortController | undefined;
  cleanup(() => {
    pages?.abort();
    props.onMatch(null);
  });

  const input = signal('');
  const normalized = computed(() => input().trim().toLowerCase());
  const hasQuery = () => !!normalized();
  const changeQuery = (value: string) => {
    if (!value.trim()) {
      pages?.abort();
      pages = undefined;
    }
    input.set(value);
  };
  const search = computed(() => createChatSearch(normalized()));
  let previous: ReturnType<typeof createChatSearch> | undefined;
  effect(() => {
    const index = search();
    const next = index.update(props.rows);
    untracked(() => {
      const jump = index !== previous || next?.rowKey !== props.hit?.rowKey;
      props.onMatch(next);
      if (next && jump) props.onJump(next.index);
    });
    previous = index;
  });
  const resultLabel = computed(() => matchLabel(props.hit, props.hasEarlier));
  let announced: { query: string; result: string } | undefined;
  effect(() => {
    const query = normalized();
    if (!query) {
      announced = undefined;
      return;
    }
    const result = resultLabel();
    if (announced?.query === query && announced.result === result) return;
    if (!props.active || props.busy || lifecycle() !== 'active') return;
    const timer = setTimeout(() => {
      announced = { query, result };
      announce(result);
    }, 350);
    cleanup(() => clearTimeout(timer));
  });
  const canMove = computed(() => canMoveSearch(props.hit?.total ?? 0));
  const move = (step: -1 | 1) => {
    if (!canMove()) return;
    const next = search().move(step);
    if (!next) return;
    hapticSelection();
    props.onMatch(next);
    props.onJump(next.index);
  };
  let field: InputRef | undefined;
  const focused = signal(false);
  const keyScope = computed(() => props.keyScope(focused()));
  effect(() => {
    const when = keyScope();
    if (!when) return;
    cleanup(keymap.bind('mod+f', () => field?.focus(), { when, title: tr('Search in Chat') }));
    cleanup(keymap.bind('escape', props.onClose, { when }));
  });
  effect(() => {
    const when = keyScope();
    if (!when || !canMove()) return;
    cleanup(keymap.bind('mod+g', () => move(1), { when, title: tr('Next match') }));
    cleanup(keymap.bind('mod+shift+g', () => move(-1), { when, title: tr('Previous match') }));
  });

  const count = () =>
    props.hit
      ? formatCount(props.hit.position) + ' / ' + formatCount(props.hit.total)
      : matchLabel(null, props.hasEarlier);
  const earlierTitle = () =>
    props.busy ? tr('Loading…') : props.failed ? tr('Retry') : tr('Search earlier messages');
  const button = {
    width: spacing.rowMinHeight,
    height: spacing.rowMinHeight,
    borderRadius: spacing.pillRadius,
    alignItems: 'center',
    justifyContent: 'center',
  } as const;

  return (
    <View
      testID="chat-search"
      style={{
        ...glassSurfaceStyle(spacing.panelRadius),
        paddingHorizontal: 6,
        paddingVertical: 2,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap' }}>
        <View
          style={{
            flexGrow: 1,
            flexBasis: 112,
            flexDirection: 'row',
            alignItems: 'center',
            minWidth: 0,
          }}
        >
          <If
            when={input().length > 0}
            else={
              <View style={button}>
                <Icon name="search" size={16} color={token('glass-foreground')} />
              </View>
            }
          >
            <Button
              accessibilityLabel={tr('Clear search')}
              onPress={() => {
                if (platform.os === 'ios') field?.commitComposition();
                changeQuery('');
                if (platform.os === 'ios') field?.focus();
              }}
              style={button}
            >
              <Icon name="close" size={16} color={token('glass-foreground')} />
            </Button>
          </If>
          <Input
            ref={(ref) => (field = ref)}
            autoFocus
            onFocus={() => focused.set(true)}
            onBlur={() => focused.set(false)}
            autoCapitalize="none"
            autoCorrect={false}
            returnKeyType="search"
            submitBehavior={platform.os === 'ios' ? 'submit' : undefined}
            onSubmit={platform.os === 'ios' ? () => move(1) : undefined}
            accessibilityLabel={tr('Search in Chat')}
            placeholder={tr('Search…')}
            value={input()}
            onChange={({ value }) => changeQuery(value)}
            style={{
              ...type.body,
              minHeight: spacing.rowMinHeight,
              minWidth: 0,
              flex: 1,
              backgroundColor: 'transparent',
              color: token('glass-foreground'),
              placeholderColor: token('glass-muted'),
            }}
          />
        </View>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            marginLeft: 'auto',
            flexWrap: 'wrap',
            maxWidth: '100%',
          }}
        >
          <If when={hasQuery()}>
            <Text
              accessible
              accessibilityLabel={matchLabel(props.hit, props.hasEarlier)}
              style={{
                ...type.footnote,
                fontVariant: ['tabular-nums'],
                color: token('glass-foreground'),
                paddingHorizontal: 4,
              }}
            >
              {count()}
            </Text>
            <Button
              accessibilityLabel={tr('Previous match')}
              disabled={!canMove()}
              onPress={() => move(-1)}
              style={button}
            >
              <View style={{ transform: [{ rotate: '180deg' }] }}>
                <Icon name="chevronDown" color={token('glass-foreground')} />
              </View>
            </Button>
            <Button
              accessibilityLabel={tr('Next match')}
              disabled={!canMove()}
              onPress={() => move(1)}
              style={button}
            >
              <Icon name="chevronDown" color={token('glass-foreground')} />
            </Button>
          </If>
          <Button accessibilityLabel={tr('Done')} onPress={props.onClose} style={button}>
            <Icon name="check" size={22} strokeWidth={2.5} color={token('glass-foreground')} />
          </Button>
        </View>
      </View>
      <If when={hasQuery() && props.hasEarlier}>
        <Button
          accessibilityLabel={earlierTitle()}
          disabled={props.busy || props.offline}
          onPress={() => {
            pages ??= new AbortController();
            props.onEarlier(pages.signal);
          }}
          style={{
            minHeight: spacing.rowMinHeight,
            alignItems: 'center',
            justifyContent: 'center',
            borderRadius: spacing.controlRadius,
          }}
        >
          <Text
            style={{
              ...type.subheadlineMedium,
              textAlign: 'center',
              color: token('glass-foreground'),
            }}
          >
            {earlierTitle()}
          </Text>
        </Button>
      </If>
    </View>
  );
}
