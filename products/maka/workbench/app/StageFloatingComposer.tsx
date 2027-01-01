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
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  Tooltip,
  lookRadius,
  resolveButtonRecipe,
  resolveControlStyle,
  resolveFloatingElevation,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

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

  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const floatingFg = (role: 'text' | 'secondary' | 'muted' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'floating' });
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const sendActive = () => running() || canSend();
  const sendIconColor = () => {
    const t = theme();
    if (sendActive()) {
      return resolveButtonRecipe(t, { emphasis: 'primary', size: 'sm', surface: 'floating' })
        .foregroundColor;
    }
    const bg = t.surfaces.floating.background;
    const subtle = resolveButtonRecipe(t, { emphasis: 'subtle', size: 'sm', surface: 'floating' });
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds.muted,
      [
        resolveOpaqueLayer(subtle.backgroundColor, bg),
        resolveOpaqueLayer(subtle.hoverBackgroundColor, bg),
        resolveOpaqueLayer(subtle.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const elevationShadow = () => resolveFloatingElevation(theme());

  return (
    <View
      style={{
        display: props.hidden ? 'none' : 'flex',
        flexDirection: 'column',
        width: '100%',
        maxWidth: 560,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 16),
        backgroundColor: theme().surfaces.floating.background,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        ...(elevationShadow() ? { boxShadow: elevationShadow() } : {}),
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
          emphasis="quiet"
          size="sm"
          surface="floating"
          accessibilityLabel={minimized() ? tr('Expand conversation') : tr('Collapse conversation')}
          tooltip={
            <Tooltip
              content={minimized() ? tr('Expand conversation') : tr('Collapse conversation')}
            />
          }
          onPress={() => {
            animateDisclosure();
            if (expanded()) expanded.set(false);
            else minimized.set(!minimized());
          }}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name={minimized() ? 'up' : 'minus'} size={14} color={floatingFg('muted')} />
        </Button>

        <Button
          emphasis="quiet"
          size="sm"
          surface="floating"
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
            paddingVertical: 0,
            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 8,
          }}
        >
          <Icon
            name={running() ? 'statusRecorded' : 'conversation'}
            size={14}
            color={running() ? floatingFg('accentText') : floatingFg('secondary')}
          />
          <Text
            style={[
              {
                fontSize: FONT_SIZES.secondary,
                lineHeight: theme().terminal ? 16 : 20,
                color: floatingFg('text'),
                fontWeight: FONT_WEIGHTS.medium,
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
              ...(reduceMotion() || theme().terminal
                ? {}
                : { transition: `transform ${theme().motion.collapse}ms ${theme().motion.ease}` }),
            }}
          >
            <Icon name="up" size={12} color={floatingFg('muted')} />
          </View>
        </Button>

        <Button
          emphasis="quiet"
          size="sm"
          surface="floating"
          accessibilityLabel={tr('Exit fullscreen')}
          tooltip={<Tooltip content={tr('Exit fullscreen')} />}
          onPress={props.exitFullscreen}
          style={{
            ...resolveControlStyle(theme(), { touch: shared.isTouchIdiom() }),
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="minimize" size={14} color={floatingFg('muted')} />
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
            borderTopColor: theme().colors.lineSoft,
            paddingHorizontal: 8,
            paddingVertical: 4,
            backgroundColor: theme().surfaces.panel.background,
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
            borderTopColor: theme().colors.lineSoft,
            paddingHorizontal: 12,
            paddingVertical: 8,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Button
            emphasis="quiet"
            size="sm"
            surface="floating"
            accessibilityLabel={tr('Add to message')}
            tooltip={<Tooltip content={tr('Add to message')} />}
            onPress={props.exitFullscreen}
            style={{
              width: 28,
              height: 28,
              minHeight: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="plus" size={15} color={floatingFg('muted')} />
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
              fontSize: FONT_SIZES.body,
              lineHeight: theme().terminal ? 16 : 20,
              flex: 1,
              minWidth: 0,
              height: inputHeight(),
              color: theme().surfaces.floating.foregrounds.text,
            }}
          />
          <Button
            emphasis={sendActive() ? 'primary' : 'subtle'}
            size="sm"
            surface="floating"
            accessibilityLabel={running() ? tr('Stop response') : tr('Send message')}
            disabled={!sendActive()}
            onPress={running() ? props.stop : send}
            style={{
              width: 28,
              height: 28,
              minHeight: 28,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name={running() ? 'stop' : 'send'} size={14} color={sendIconColor()} />
          </Button>
        </View>
      </If>
    </View>
  );
}
