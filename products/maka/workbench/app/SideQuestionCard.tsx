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
  context,
  createAnimatedValue,
  effect,
  keymap,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type GestureResponderEvent,
  type InputRef,
  type JSX,
} from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { hasOpenModalSurface } from './ModalDialog';
import type { AgentSession, QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import {
  hasComposerContent,
  type ComposerSession,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { DraftQuotes } from '../../../../plugins/agent/composer/ui/DraftQuotes';
import { Icon } from './Icon';
import { STREAM_TOKENS } from './streamPacing';
import { sendBlockNotice } from '../../../../plugins/agent/composer/ui/sendBlockNotice';
import { AgentLoader, createRiseMotion } from './Loading';
import { tr } from './locale';
import { RoomReactionBurst } from './RoomReactions';
import { sessionStatusCaption } from './sessionStatus';
import { motionEnabled, ROOM_SPRING } from './roomMotion';
import { sideFollowUps, type SideFollowUp } from './sideQuestions';
import { errorText, renderText } from './text';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlDisabledStyle,
  floatingElevation,
  IconButton,
  layered,
  lineWidth,
  PILL,
  quietFocusStyle,
  radius,
  selectedRowStyle,
  stateLayer,
  textTooltip,
  fontWeights,
  fontSizes,
} from './ui';

const INSET = 16;
const MAX_INPUT_HEIGHT = 120;

export interface SideCardDragHandle {
  enabled(): boolean;
  dragging(): boolean;
  start(event: GestureResponderEvent): void;
  move(event: GestureResponderEvent): void;
  release(event: GestureResponderEvent): void;
  terminate(): void;
}

type SideCardDragContext = ReturnType<typeof context<SideCardDragHandle | null>>;
const SIDE_CARD_DRAG_CONTEXTS_KEY = Symbol.for('maka.workbench.sideCardDragContexts');
type GlobalWithSideCardDragContexts = typeof globalThis & {
  [SIDE_CARD_DRAG_CONTEXTS_KEY]?: WeakMap<typeof context, SideCardDragContext>;
};
// Plugin views bundle their own copy of this module in the same NSH runtime, while separate
// app instances/HMR create distinct `context` functions; keying by `context` shares one provider
// across bundles without reusing a disposed instance's reactive graph.
export const sideCardDragContext = (): SideCardDragContext => {
  const host = globalThis as GlobalWithSideCardDragContexts;
  const contexts = (host[SIDE_CARD_DRAG_CONTEXTS_KEY] ??= new WeakMap());
  let current = contexts.get(context);
  if (!current) {
    current = context<SideCardDragHandle | null>(null);
    contexts.set(context, current);
  }
  return current;
};

/**
 * The card a side question stands in: one step above the panel it is beside.
 * It arrives from the side it stays on.
 */
export function SideCardFrame(props: { children: JSX.Element }) {
  const shown = createAnimatedValue(motionEnabled() ? 0 : 1);
  if (motionEnabled()) void shown.spring(1, { stiffness: 320, damping: 30 });
  cleanup(() => shown.stop());
  return (
    <View
      style={{
        flexShrink: 1,
        minHeight: 0,
        borderRadius: radius(14),
        borderWidth: lineWidth(),
        borderColor: C.lineSoft,
        // Beside the conversation, in the tone of what stands beside it (the
        // sidebar's); what is said inside steps back up to the panel's.
        backgroundColor: C.chrome,
        boxShadow: floatingElevation(),
        overflow: 'hidden',
        opacity: shown,
        transform: [
          { translateX: shown.interpolate({ inputRange: [0, 1], outputRange: [20, 0] }) },
        ],
      }}
    >
      {props.children}
    </View>
  );
}

/** What a side question asks about: the passages, set apart by a rule. */
export function SideQuotes(props: { quotes: readonly QuoteRef[] }) {
  return (
    <View style={{ gap: 8 }}>
      <Each of={props.quotes} key={(_, index) => index}>
        {(quote) => (
          <View style={{ borderLeftWidth: 2, borderColor: C.accent, paddingLeft: 10 }}>
            <Text
              style={[
                { ...captionTextStyle, color: C.secondary },
                { numberOfLines: 3, textOverflow: 'ellipsis', userSelect: 'text' },
              ]}
            >
              {quote().text}
            </Text>
          </View>
        )}
      </Each>
    </View>
  );
}

function sideInputStyle() {
  return {
    ...bodyTextStyle,
    padding: 0,
    color: C.text,
    placeholderColor: C.muted,
    backgroundColor: 'transparent',
  } as const;
}

function InputRow(props: {
  attach?(node: InputRef): void;
  label: string;
  placeholder: string;
  value: string;
  readonly: boolean;
  change(value: string): void;
  submit(): void;
  action: JSX.Element;
}) {
  const height = signal<number>(bodyTextStyle.lineHeight);
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'flex-end',
        flexShrink: 0,
        gap: 8,
        paddingLeft: INSET,
        paddingRight: 8,
        paddingVertical: 8,
      }}
    >
      <View style={{ flex: 1, minWidth: 0, paddingVertical: 4 }}>
        <Input
          ref={props.attach}
          autoFocus
          multiline
          submitBehavior="submit"
          accessibilityLabel={props.label}
          placeholder={props.placeholder}
          value={props.value}
          readonly={props.readonly}
          onChange={({ value }) => props.change(value)}
          onSubmit={props.submit}
          onContentSizeChange={({ size }) => height.set(Math.min(size.height, MAX_INPUT_HEIGHT))}
          style={{ ...sideInputStyle(), height: height() }}
        />
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>{props.action}</View>
    </View>
  );
}

/**
 * A side question before it is asked: what it is about, and where to ask.
 * Its conversation is created when the question is sent.
 */
export function SideAskCard(props: {
  quotes: readonly QuoteRef[];
  ask(question: string): Promise<void>;
  close(): void;
}) {
  const text = signal('');
  const asking = signal(false);
  const failure = signal('');
  const drag = sideCardDragContext()();
  const focused = signal(false);
  effect(() => {
    if (focused() && !hasOpenModalSurface() && !(drag?.dragging() ?? false))
      return keymap.bind('escape', () => props.close(), { when: 'always' });
  });
  const ask = () => {
    const question = text().trim();
    if (asking() || question === '') return;
    asking.set(true);
    failure.set('');
    props.ask(question).catch((reason) => {
      failure.set(renderText(errorText(reason, 'Could not ask the side question.')));
      asking.set(false);
    });
  };
  return (
    <View
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{ flexShrink: 1, minHeight: 0 }}
    >
      <SideHeader title={() => ''} close={props.close} />
      <If when={props.quotes.length > 0}>
        <Scroll style={{ flexShrink: 1, minHeight: 0, maxHeight: 160 }}>
          <View style={{ paddingTop: INSET, paddingHorizontal: INSET }}>
            <SideQuotes quotes={props.quotes} />
          </View>
        </Scroll>
      </If>
      <InputRow
        label={tr('Ask a side question')}
        placeholder={props.quotes.length > 0 ? tr('Ask about this') : tr('Ask about this reply')}
        value={text()}
        readonly={asking()}
        change={(value) => text.set(value)}
        submit={ask}
        action={
          <IconButton
            label={tr('Send message')}
            icon={asking() ? 'loader' : 'send'}
            disabled={asking() || text().trim() === ''}
            onPress={ask}
          />
        }
      />
      <If when={failure() !== ''}>
        <Text
          style={[
            { ...captionTextStyle, color: C.danger, paddingHorizontal: INSET, paddingBottom: 12 },
            { userSelect: 'text' },
          ]}
        >
          {failure()}
        </Text>
      </If>
    </View>
  );
}

/** A side question card's first row: what it is, and the ways out of it. */
export function SideHeader(props: { title(): string; expand?(): void; close(): void }) {
  const drag = sideCardDragContext()();
  const canDrag = () => drag?.enabled() ?? false;
  const isDragging = () => drag?.dragging() ?? false;
  const label = () => props.title() || tr('Side question');
  const rise = createRiseMotion({
    distance: captionTextStyle.fontSize * STREAM_TOKENS.rise.distanceEm,
    initialVisible: true,
  });
  let lastLabel = untracked(label);
  effect(() => {
    const next = label();
    if (next === lastLabel) return;
    lastLabel = next;
    rise.play();
  });
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        height: 40,
        paddingRight: 4,
        borderBottomWidth: 1,
        borderBottomColor: C.lineSoft,
      }}
    >
      <View
        onStartShouldSetResponder={drag ? () => canDrag() : undefined}
        onResponderTerminationRequest={drag ? () => false : undefined}
        onResponderGrant={drag ? (event) => drag.start(event) : undefined}
        onResponderMove={drag ? (event) => drag.move(event) : undefined}
        onResponderRelease={drag ? (event) => drag.release(event) : undefined}
        onResponderTerminate={drag ? () => drag.terminate() : undefined}
        style={{
          flex: 1,
          minWidth: 0,
          alignSelf: 'stretch',
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          paddingLeft: 12,
          paddingRight: 8,
          cursor: canDrag() ? (isDragging() ? 'grabbing' : 'grab') : undefined,
        }}
      >
        <Icon name="ask" color={C.secondary} size={14} />
        <View
          style={{
            flex: 1,
            minWidth: 0,
            opacity: rise.opacity,
            transform: [{ translateY: rise.translateY }],
          }}
        >
          <Text
            style={{
              ...captionTextStyle,
              fontWeight: fontWeights.medium,
              color: C.secondary,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {label()}
          </Text>
        </View>
      </View>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <If when={props.expand !== undefined}>
          <IconButton label={tr('Open as a conversation')} icon="expand" onPress={props.expand!} />
        </If>
        <IconButton label={tr('Close side question')} icon="close" onPress={props.close} />
      </View>
    </View>
  );
}

/** One reaction: it springs when pressed, bursts, and then does what it says. */
function Reaction(props: {
  emoji: string;
  label: string;
  /** The label stands beside the emoji; without it the tooltip carries it. */
  labelled?: boolean;
  disabled?: boolean;
  onPressStart?(): boolean | void;
  act(): void;
}) {
  const scale = createAnimatedValue(1);
  const tilt = createAnimatedValue(0);
  const burst = signal(0);
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    clearTimeout(timer);
    scale.stop();
    tilt.stop();
  });
  const press = () => {
    if (props.disabled || timer !== undefined) return;
    if (props.onPressStart?.() === false) return;
    if (!motionEnabled()) return props.act();
    scale.stop();
    tilt.stop();
    scale.set(0.78);
    tilt.set(-12);
    void scale.spring(1, ROOM_SPRING.pillBounce);
    void tilt.spring(0, ROOM_SPRING.pillTilt);
    burst.set(burst() + 1);
    // The reaction is seen before what it does takes its place.
    timer = setTimeout(() => {
      timer = undefined;
      props.act();
    }, 220);
  };
  return (
    <View style={{ position: 'relative' }}>
      <If when={burst() > 0}>
        <Each of={[burst()]} key={(id) => id}>
          {() => <RoomReactionBurst emoji={props.emoji} onDone={() => burst.set(0)} />}
        </Each>
      </If>
      <Button
        accessibilityLabel={props.label}
        tooltip={props.labelled ? undefined : textTooltip(() => props.label)}
        disabled={props.disabled}
        onPress={press}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          height: 28,
          paddingHorizontal: props.labelled ? 10 : 7,
          borderRadius: radius(PILL),
          backgroundColor: props.labelled ? C.card : 'transparent',
        }}
        hoverStyle={{
          backgroundColor: props.labelled ? layered(C.card, 'hover') : stateLayer('hover'),
        }}
        activeStyle={{
          backgroundColor: props.labelled ? layered(C.card, 'press') : stateLayer('press'),
        }}
        focusStyle={quietFocusStyle()}
        disabledStyle={controlDisabledStyle}
      >
        <Text
          style={{
            fontSize: fontSizes.title,
            lineHeight: 20,
            transform: [
              { scale },
              {
                rotate: tilt.interpolate({ inputRange: [-12, 0], outputRange: ['-12deg', '0deg'] }),
              },
            ],
          }}
        >
          {props.emoji}
        </Text>
        <If when={props.labelled}>
          <Text style={{ ...captionTextStyle, color: C.secondary }}>{props.label}</Text>
        </If>
      </Button>
    </View>
  );
}

/**
 * What can be done with a side question's answer in one press: ask on with a
 * ready follow-up, or settle where the side question goes.
 */
export function SideReactions(props: {
  followUp(item: SideFollowUp): Promise<boolean> | boolean | void;
  attach(): void;
  /** Whether the reference was put in the main draft. */
  attached(): boolean;
  resolve(): void;
  archive(): void;
}) {
  const sendingFollowUp = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const submitFollowUp = (item: SideFollowUp) => {
    let outcome: Promise<boolean> | boolean | void;
    try {
      outcome = props.followUp(item);
    } catch {
      if (alive) sendingFollowUp.set(false);
      return;
    }
    if (outcome === false) {
      if (alive) sendingFollowUp.set(false);
      return;
    }
    if (outcome !== undefined && typeof outcome !== 'boolean') {
      void Promise.resolve(outcome).then(
        (started) => {
          if (alive && !started) sendingFollowUp.set(false);
        },
        () => {
          if (alive) sendingFollowUp.set(false);
        },
      );
    }
  };
  return (
    <View
      style={{
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        gap: 6,
        paddingHorizontal: INSET - 4,
        paddingTop: 8,
        paddingBottom: 8,
        // With the input under it, a band apart from the answer that scrolls above.
        borderTopWidth: 1,
        borderTopColor: C.lineSoft,
        backgroundColor: C.panel,
      }}
    >
      <Each of={sideFollowUps()} key={(item) => item.emoji}>
        {(item) => (
          <Reaction
            labelled
            disabled={sendingFollowUp()}
            emoji={item().emoji}
            label={item().label}
            onPressStart={() => {
              if (sendingFollowUp()) return false;
              sendingFollowUp.set(true);
              return true;
            }}
            act={() => submitFollowUp(item())}
          />
        )}
      </Each>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2, marginLeft: 'auto' }}>
        <Reaction
          emoji="📎"
          label={props.attached() ? tr('In the main draft') : tr('Bring to the main conversation')}
          disabled={props.attached()}
          act={props.attach}
        />
        <Reaction emoji="👌" label={tr('Got it, close')} act={props.resolve} />
        <Reaction emoji="🗑️" label={tr('Discard this side question')} act={props.archive} />
      </View>
    </View>
  );
}

/** A side question card's input, under what was asked in it. */
export function SideComposer(props: {
  session(): ComposerSession<JSX.Element> | null;
  stop(): void;
  attach(node: InputRef): void;
}) {
  let editor: InputRef;
  const running = () => (props.session()?.run() ?? null) !== null;
  const failure = () => {
    const session = props.session();
    if (!session) return '';
    return session.error() || session.sends().find((send) => send.state === 'failed')?.detail || '';
  };
  const blockWarning = sendBlockNotice(
    () => props.session()?.sendBlock() ?? null,
    ['attachments', 'draft'],
  );
  const notice = () => failure() || blockWarning();
  const canSend = () => {
    const session = props.session();
    return (
      session !== null &&
      session.sendBlock() === null &&
      hasComposerContent(session.draft().trim(), session.attachments.files(), session.quotes())
    );
  };
  const send = () => {
    const session = props.session();
    if (!session || !canSend()) return;
    session.submit({ text: session.draft() });
  };
  return (
    <View style={{ borderTopWidth: 1, borderTopColor: C.lineSoft, backgroundColor: C.panel }}>
      <If when={(props.session()?.quotes().length ?? 0) > 0}>
        <View style={{ paddingHorizontal: INSET, paddingTop: 10 }}>
          <DraftQuotes owner={props.session()!} focusEditor={() => editor.focus()} send={send} />
        </View>
      </If>
      <InputRow
        attach={(node) => {
          editor = node;
          props.attach(node);
        }}
        label={tr('Ask in the side question')}
        placeholder={tr('Ask a follow-up')}
        value={props.session()?.draft() ?? ''}
        readonly={!(props.session()?.editable() ?? false)}
        change={(value) => props.session()?.changeDraft(value)}
        submit={send}
        action={
          <If
            when={running()}
            else={
              <IconButton
                label={tr('Send message')}
                icon="send"
                disabled={!canSend()}
                onPress={send}
              />
            }
          >
            <IconButton label={tr('Stop')} icon="stop" onPress={props.stop} />
          </If>
        }
      />
      <If when={notice() !== ''}>
        <Text
          style={[
            {
              ...captionTextStyle,
              color: failure() ? C.danger : C.warning,
              paddingHorizontal: INSET,
              paddingBottom: 12,
            },
            { userSelect: 'text' },
          ]}
        >
          {notice()}
        </Text>
      </If>
    </View>
  );
}

/**
 * The side questions asked beside a reply, under it, with what each is doing: each opens
 * its card. They stay when the reply's actions are hidden, so a reply shows what was asked
 * of it.
 */
export function SideNotes(props: {
  /**
   * Those not underlined in the reply (asked about all of it, or about text not found in
   * it), and underlined ones that are working, waiting or unread while their card is closed.
   */
  questions(): readonly Pick<AgentSession, 'id' | 'title' | 'activity' | 'hasUnread'>[];
  /** The side question whose card is open. */
  shown(): string | null;
  open(sessionId: string): void;
}) {
  return (
    <If when={props.questions().length > 0}>
      <View style={{ alignItems: 'flex-start', gap: 2, marginLeft: -8, marginBottom: 4 }}>
        <Each of={props.questions()} key={(item) => item.id}>
          {(item) => (
            <Button
              accessibilityLabel={tr('Side question: {title}', { title: item().title })}
              onPress={() => props.open(item().id)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                maxWidth: '100%',
                height: 28,
                paddingHorizontal: 8,
                borderRadius: radius(8),
                ...(props.shown() === item().id
                  ? selectedRowStyle()
                  : { backgroundColor: 'transparent' }),
              }}
              hoverStyle={{ backgroundColor: stateLayer('hover') }}
              activeStyle={{ backgroundColor: stateLayer('press') }}
              focusStyle={quietFocusStyle()}
            >
              <Text style={{ ...captionTextStyle, color: C.accentText }}>↳</Text>
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    flexShrink: 1,
                    color: props.shown() === item().id ? C.text : C.secondary,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {item().title}
              </Text>
              {/* The same states the sidebar shows for a conversation. */}
              <If when={item().activity === 'waiting'}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5, flexShrink: 0 }}>
                  <AgentLoader
                    state={() => 'waiting'}
                    size={13}
                    surface={() => C.card}
                    nudgeY={0}
                  />
                  <Text style={{ ...captionTextStyle, color: C.warning }}>
                    {sessionStatusCaption.waiting}
                  </Text>
                </View>
              </If>
              <If when={item().activity === 'working'}>
                <AgentLoader state={() => 'working'} size={13} surface={() => C.card} nudgeY={0} />
              </If>
              <If
                when={
                  item().activity !== 'waiting' &&
                  item().activity !== 'working' &&
                  item().hasUnread &&
                  props.shown() !== item().id
                }
              >
                <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: C.accent }} />
              </If>
            </Button>
          )}
        </Each>
      </View>
    </If>
  );
}
