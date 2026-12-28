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
  cleanup,
  effect,
  fontScale,
  lifecycle,
  screenReaderEnabled,
  setAccessibilityFocus,
  signal,
  Text,
  View,
  type JSX,
  type ViewRef,
  token,
  windowSize,
} from 'nsh';
import { motion, spacing, type } from '../theme/tokens';
import { tr } from '../locale';
import { Icon } from './Icon';
import { GroupDivider } from './InsetGroup';
import { StatusDot } from './StatusDot';

import { Button } from './Button';

export function ApprovalButton(props: {
  title: string;
  kind: 'allow' | 'session' | 'deny';
  busy?: boolean;
  floating?: boolean;
  weight: number;
  onPress: () => void;
}) {
  const color = () => {
    switch (props.kind) {
      case 'allow':
        return token(props.floating ? 'glass-primary-fg' : 'primary-foreground');
      case 'deny':
        return token(props.floating ? 'glass-foreground' : 'approval-reject');
      case 'session':
        return token(props.floating ? 'glass-accent' : 'primary');
    }
  };
  const fill = () => {
    switch (props.kind) {
      case 'allow':
        return token(props.floating ? 'glass-accent' : 'primary');
      case 'deny':
        return token(props.floating ? 'surface-elevated' : 'surface-muted');
      case 'session':
        return token(props.floating ? 'glass-action-bg' : 'approval-session-bg');
    }
  };
  return (
    <Button
      accessibilityLabel={props.title}
      disabled={props.busy}
      onPress={() => {
        if (props.busy) return;
        props.onPress();
      }}
      pressScale={props.floating ? 'none' : 'default'}
      class={
        props.floating
          ? `transition-colors duration-${motion.release} motion-reduce:transition-none disabled:opacity-45`
          : `active:opacity-85 transition-[opacity,transform] duration-${motion.release} motion-reduce:transition-none disabled:opacity-45`
      }
      activeStyle={
        props.floating
          ? {
              backgroundColor: token(
                props.kind === 'allow' ? 'glass-primary-pressed-bg' : 'glass-action-pressed-bg',
              ),
            }
          : undefined
      }
      style={{
        minHeight: spacing.rowMinHeight,
        flex: props.floating ? props.weight : 'auto',
        minWidth: spacing.rowMinHeight,
        maxWidth: '100%',
        paddingHorizontal: 5,
        paddingVertical: 8,
        borderRadius: props.floating ? spacing.controlRadius : 13,
        borderCurve: 'continuous',
        backgroundColor: fill(),
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'center',
        gap: 4,
      }}
    >
      <If when={props.kind === 'allow'}>
        <Icon name="check" size={14} color={color()} />
      </If>
      <Text
        style={{
          ...type.footnote,
          fontWeight: '600',
          color: color(),
          flexShrink: 1,
          textAlign: 'center',
        }}
      >
        {props.title}
      </Text>
    </Button>
  );
}

export function approvalFeedback<T>() {
  const outcomes = signal<T[]>([]);
  const timers = new Set<ReturnType<typeof setTimeout>>();
  let alive = true;
  cleanup(() => {
    alive = false;
    for (const timer of timers) clearTimeout(timer);
  });
  return {
    clear() {
      for (const timer of timers) clearTimeout(timer);
      timers.clear();
      outcomes.set([]);
    },
    outcomes,
    outcome: () => outcomes().at(-1) ?? null,
    show(receipt: T) {
      if (!alive) return;
      const timer = setTimeout(() => {
        timers.delete(timer);
        outcomes.update((items) => items.filter((item) => item !== receipt));
      }, 3000);
      timers.add(timer);
      outcomes.update((items) => [...items, receipt]);
    },
  };
}

export function ApprovalFeedback(props: {
  accepted: boolean | null;
  focusOutcome?: () => boolean;
}) {
  return (
    <If when={props.accepted !== null}>
      <ApprovalOutcome
        focusOutcome={props.focusOutcome}
        title={props.accepted ? tr('Allowed') : tr('Denied')}
        accepted={props.accepted === true}
      />
    </If>
  );
}

export function ApprovalOutcome(props: {
  title: string;
  accepted: boolean;
  focusOutcome?: () => boolean;
}) {
  let label: ViewRef;
  const laidOut = signal(false);
  let focused = false;
  effect(() => {
    if (focused || !laidOut() || !props.focusOutcome?.() || lifecycle() !== 'active') return;
    focused = true;
    if (screenReaderEnabled()) setAccessibilityFocus(label);
  });
  const color = () => token(props.accepted ? 'approval-accepted' : 'muted-foreground');
  return (
    <View
      style={{
        alignSelf: 'flex-start',
        maxWidth: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        paddingHorizontal: 12,
        paddingVertical: 6,
        borderRadius: spacing.pillRadius,
        backgroundColor: token(props.accepted ? 'approval-accepted-bg' : 'surface-muted'),
      }}
    >
      <Icon name={props.accepted ? 'checkCircle' : 'xCircle'} size={14} color={color()} />
      <Text
        ref={(node) => (label = node)}
        onLayout={() => laidOut.set(true)}
        style={{ ...type.footnote, flexShrink: 1, color: color() }}
      >
        {props.title}
      </Text>
    </View>
  );
}

export const stackApprovalActions = () => windowSize().width < 340 * fontScale();

export function ApprovalActions(props: {
  allowLabel?: string;
  denyLabel?: string;
  onAllow?: () => void;
  onDeny?: () => void;
  onAllowSession?: () => void;
  busy?: boolean;
  floating?: boolean;
}) {
  return (
    <View
      style={{
        flexDirection: !props.floating && stackApprovalActions() ? 'column' : 'row',
        flexWrap: props.floating ? 'nowrap' : 'wrap',
        gap: 8,
      }}
    >
      <If when={props.onDeny && props.denyLabel}>
        <ApprovalButton
          title={props.denyLabel!}
          kind="deny"
          weight={props.onAllowSession ? 0.72 : 1}
          busy={props.busy}
          floating={props.floating}
          onPress={props.onDeny!}
        />
      </If>
      <If when={props.onAllowSession}>
        <ApprovalButton
          title={tr('This session')}
          kind="session"
          weight={1.04}
          busy={props.busy}
          floating={props.floating}
          onPress={props.onAllowSession!}
        />
      </If>
      <If when={props.onAllow && props.allowLabel}>
        <ApprovalButton
          title={props.allowLabel!}
          kind="allow"
          weight={props.onAllowSession ? 1.24 : 1}
          busy={props.busy}
          floating={props.floating}
          onPress={props.onAllow!}
        />
      </If>
    </View>
  );
}

export function ApprovalCard(props: {
  headingRef?: (node: ViewRef) => void;
  focusOutcome?: () => boolean;
  badge: string;
  timestamp?: string;
  sourceLine?: string;
  children?: JSX.Element;
  title: string;
  detail?: string;
  monospaceDetail?: boolean;
  busy?: boolean;
  allowLabel?: string;
  denyLabel?: string;
  accepted?: boolean;
  inline?: boolean;
  onAllowSession?: () => void;
  onAllow?: () => void;
  onDeny?: () => void;
  onPress?: () => void;
  divider?: boolean;
}) {
  return (
    <View>
      <View
        style={{
          paddingHorizontal: 16,
          paddingVertical: 14,
          gap: 10,
        }}
      >
        <View
          role={props.onPress ? 'button' : undefined}
          onPress={props.onPress}
          class={props.onPress ? 'active:bg-row-pressed' : undefined}
          style={{ gap: 6 }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                maxWidth: '100%',
                flexShrink: 1,
                paddingHorizontal: 8,
                paddingVertical: 3,
                borderRadius: 6,
                borderCurve: 'continuous',
                backgroundColor: token('warning-tint'),
              }}
            >
              <StatusDot kind="waiting" size={6} />
              <Text
                style={{
                  ...type.caption,
                  fontWeight: '600',
                  flexShrink: 1,
                  color: token('warning'),
                }}
              >
                {props.badge}
              </Text>
            </View>
            <If when={props.timestamp}>
              <Text
                style={{
                  ...type.caption,
                  fontVariant: ['tabular-nums'],
                  color: token('tertiary-foreground'),
                }}
              >
                {props.timestamp}
              </Text>
            </If>
          </View>

          <If when={props.sourceLine}>
            <Text
              style={{
                ...type.footnote,
                color: token('muted-foreground'),
                numberOfLines: props.inline ? undefined : 1,
                textOverflow: props.inline ? undefined : 'ellipsis',
              }}
            >
              {props.sourceLine}
            </Text>
          </If>
          <If when={props.title}>
            <Text
              ref={props.headingRef}
              role={props.inline ? 'header' : undefined}
              style={{
                ...type.headline,
                color: token('foreground'),
                numberOfLines: props.inline ? undefined : 2,
                textOverflow: props.inline ? undefined : 'ellipsis',
              }}
            >
              {props.title}
            </Text>
          </If>
          <If when={props.detail}>
            <View
              style={{
                paddingHorizontal: 10,
                paddingVertical: 8,
                borderRadius: 8,
                borderCurve: 'continuous',
                backgroundColor: token(props.inline ? 'inline-command' : 'grouped-bg'),
              }}
            >
              <Text
                style={{
                  ...(props.monospaceDetail ? type.mono : type.subheadline),
                  color: token('foreground'),
                }}
              >
                {props.detail}
              </Text>
            </View>
          </If>
        </View>

        {props.children}
        <If
          when={props.accepted !== undefined}
          else={
            <If when={props.onAllow || props.onDeny}>
              <ApprovalActions
                allowLabel={props.allowLabel}
                denyLabel={props.denyLabel}
                busy={props.busy}
                onAllow={props.onAllow}
                onAllowSession={props.onAllowSession}
                onDeny={props.onDeny}
              />
            </If>
          }
        >
          <ApprovalFeedback accepted={props.accepted ?? null} focusOutcome={props.focusOutcome} />
        </If>
      </View>
      <If when={props.divider}>
        <GroupDivider inset={spacing.pageX} />
      </If>
    </View>
  );
}
