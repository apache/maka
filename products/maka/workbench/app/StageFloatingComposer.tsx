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

import { cleanup, effect, reduceMotion, signal, Text, View, windowSize, type JSX } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { hasComposerContent } from '../../../../packages/plugin-sdk/src/composer-view.js';
import { DraftQuotes } from '../../../../plugins/agent/composer/ui/DraftQuotes';
import type {
  ComposerSession,
  ConversationSessionHandle,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { Icon } from './Icon';
import { tr } from './locale';
import { toast } from './toastStore';
import {
  animateDisclosure,
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlStyle,
  floatingElevation,
  lineWidth,
  motion,
  PILL,
  quietActiveStyle,
  quietHoverStyle,
  radius,
  stateLayer,
  textTooltip,
  fontWeights,
} from './ui';

const MAX_INPUT_HEIGHT = 88;

type ComposerOwner = Pick<ConversationSessionHandle, 'floatingComposer'>;

export function StageComposerOutlet(props: {
  sessionId(): string | null;
  primary: ComposerOwner;
  resolve(id: string): ComposerOwner | undefined;
}) {
  const owners = () => {
    const id = props.sessionId();
    const owner = id === null ? props.primary : props.resolve(id);
    return owner ? [owner] : [];
  };
  return (
    <Each of={owners()} key={(owner) => owner}>
      {(owner) => owner().floatingComposer?.() as JSX.Element | null}
    </Each>
  );
}

/**
 * Floating mini-conversation and follow-up composer shown at the bottom center
 * of the Workspace Stage when in Fullscreen mode.
 */
export function StageFloatingComposer(props: {
  hidden?: boolean;
  attachFocus?(focus: (() => void) | null): void;
  title(): string;
  session(): ComposerSession<JSX.Element> | null;
  stop(): void;
  exitFullscreen(): void;
  transcript(): JSX.Element | null;
}) {
  let followupInput: { focus(): void } | null = null;
  const expanded = signal(false);
  const minimized = signal(false);
  const inputHeight = signal(20);
  props.attachFocus?.(() => {
    const session = props.session();
    minimized.set(false);
    queueMicrotask(() => {
      if (session && props.session() === session && !props.hidden) followupInput?.focus();
    });
  });
  cleanup(() => props.attachFocus?.(null));
  effect(() => {
    if (props.session()?.focusedQuote?.() != null) minimized.set(false);
  });

  const running = () => (props.session()?.run() ?? null) !== null;
  const draft = () => props.session()?.draft() ?? '';
  const canSend = () => {
    const session = props.session();
    if (!session || !session.editable()) return false;
    return hasComposerContent(
      session.draft().trim(),
      session.attachments.files(),
      session.quotes(),
    );
  };

  const send = () => {
    const session = props.session();
    if (!session || !canSend()) return;
    const text = session.draft();
    if (text.startsWith('/')) {
      props.exitFullscreen();
      return;
    }
    const block = session.sendBlock();
    if (block) {
      toast.show({ id: 'stage-composer.refused', tone: 'warning', message: block.message });
      return;
    }
    session.submit({ text });
  };

  return (
    <View
      style={{
        display: props.hidden ? 'none' : 'flex',
        flexDirection: 'column',
        width: '100%',
        maxWidth: 560,
        borderRadius: radius(16),
        backgroundColor: C.floating,
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        boxShadow: floatingElevation(),
        overflow: 'hidden',
      }}
    >
      {/* Top conversation title pill bar */}
      <View
        style={{
          height: 36,
          paddingHorizontal: 8,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
        }}
      >
        <Button
          accessibilityLabel={minimized() ? tr('Expand conversation') : tr('Collapse conversation')}
          tooltip={textTooltip(() =>
            minimized() ? tr('Expand conversation') : tr('Collapse conversation'),
          )}
          onPress={() => {
            animateDisclosure();
            if (expanded()) expanded.set(false);
            else minimized.set(!minimized());
          }}
          style={{
            ...controlStyle(),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name={minimized() ? 'up' : 'minus'} size={14} color={C.muted} />
        </Button>

        <Button
          accessibilityLabel={expanded() ? tr('Collapse conversation') : tr('Expand conversation')}
          onPress={() => {
            animateDisclosure();
            minimized.set(false);
            expanded.set(!expanded());
          }}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 8,
            borderRadius: radius(8),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
          }}
          hoverStyle={quietHoverStyle()}
          activeStyle={quietActiveStyle()}
        >
          <Icon
            name={running() ? 'statusRecorded' : 'conversation'}
            size={14}
            color={running() ? C.accentText : C.secondary}
          />
          <Text
            style={[
              {
                ...captionTextStyle,
                color: C.text,
                fontWeight: fontWeights.medium,
                flexShrink: 1,
                minWidth: 0,
              },
              { numberOfLines: 1 },
            ]}
          >
            {props.title() || tr('Untitled conversation')}
          </Text>
          <View
            style={{
              rotate: expanded() ? '180deg' : '0deg',
              ...(reduceMotion()
                ? {}
                : { transition: `transform ${motion.collapse}ms ${motion.ease}` }),
            }}
          >
            <Icon name="up" size={12} color={C.muted} />
          </View>
        </Button>

        <Button
          accessibilityLabel={tr('Exit fullscreen')}
          tooltip={textTooltip(() => tr('Exit fullscreen'))}
          onPress={props.exitFullscreen}
          style={{
            ...controlStyle(),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="minimize" size={14} color={C.muted} />
        </Button>
      </View>

      {/* Expandable live mini-conversation exchange */}
      <If when={expanded() && !minimized()}>
        <View
          style={{
            maxHeight: Math.min(280, Math.max(120, windowSize().height - 168)),
            minHeight: 0,
            flexShrink: 1,
            borderTopWidth: 1,
            borderTopColor: C.lineSoft,
            paddingHorizontal: 8,
            paddingVertical: 4,
            backgroundColor: C.panel,
          }}
        >
          {props.transcript()}
        </View>
      </If>

      <If when={!minimized() && (props.session()?.quotes().length ?? 0) > 0}>
        <View style={{ paddingHorizontal: 12, paddingTop: 8 }}>
          <DraftQuotes
            owner={props.session()!}
            focusEditor={() => followupInput?.focus()}
            send={send}
          />
        </View>
      </If>

      {/* Follow-up input bar */}
      <If when={!minimized()}>
        <View
          style={{
            borderTopWidth: 1,
            borderTopColor: C.lineSoft,
            paddingHorizontal: 12,
            paddingVertical: 8,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Button
            accessibilityLabel={tr('Add to message')}
            tooltip={textTooltip(() => tr('Add to message'))}
            onPress={props.exitFullscreen}
            style={{
              width: 28,
              height: 28,
              borderRadius: radius(PILL),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="plus" size={15} color={C.muted} />
          </Button>
          <View
            role="button"
            accessibilityLabel={tr('Ask a follow-up')}
            onPress={() => followupInput?.focus()}
            style={{
              position: 'absolute',
              top: 0,
              right: 44,
              bottom: 0,
              left: 44,
            }}
          />
          <Input
            ref={(node) => {
              followupInput = node;
            }}
            multiline
            submitBehavior="submit"
            accessibilityLabel={tr('Message composer')}
            placeholder={tr('Ask a follow-up')}
            value={draft()}
            readonly={!(props.session()?.editable() ?? false)}
            onChange={({ value }) => {
              props.session()?.changeDraft(value);
            }}
            onSubmit={send}
            onContentSizeChange={({ size }) =>
              inputHeight.set(Math.max(20, Math.min(size.height, MAX_INPUT_HEIGHT)))
            }
            style={{
              ...bodyTextStyle,
              flex: 1,
              minWidth: 0,
              height: inputHeight(),
              color: C.text,
            }}
          />
          <Button
            accessibilityLabel={running() ? tr('Stop response') : tr('Send message')}
            disabled={!running() && !canSend()}
            onPress={running() ? props.stop : send}
            style={{
              width: 28,
              height: 28,
              borderRadius: radius(PILL),
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: running() || canSend() ? C.action : stateLayer('hover'),
            }}
            surface={running() || canSend() ? 'action' : 'quiet'}
          >
            <Icon
              name={running() ? 'stop' : 'send'}
              size={14}
              color={running() || canSend() ? C.onAction : C.muted}
            />
          </Button>
        </View>
      </If>
    </View>
  );
}
