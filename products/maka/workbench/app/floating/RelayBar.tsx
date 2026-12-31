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

import { cleanup, computed, effect, keymap, platform, signal, Text, untracked, View } from 'nsh';
import { host as native } from 'maka/host';
import { Icon, type IconName } from '../Icon';
import { WorkbenchInput } from '../WorkbenchInput';
import {
  Button,
  FONT_SIZES,
  lookRadius,
  resolveButtonRecipe,
  Tooltip,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import { tr } from '../locale';
import { isCallTextActive, realtime } from '../bakaRealtime';
import {
  confirmSend,
  dismissSend,
  loadDraft,
  pendingSends,
  recoverSend,
  restoreSend,
  reserveSend,
  saveDraft,
  useHost,
  type Output,
} from '../host';
import { roomResult } from '../roomMessage';
import { dictationPreferences, supportsDictation } from '../dictationPreferences';
import { localizeDictationError } from '../InlineDictation';
import { controlRadius } from './FloatingOverlayController';
import { createRelayJournal } from './relayJournal';
import { reportClipboardError, writeClipboardText } from '../MessageCopy';
import { createRelay, steerSelection, stopRelay, type RelayState, type Editor } from './voiceRelay';

const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

function Countdown(props: { deadline: number }) {
  const theme = () => useResolvedTheme();
  const remaining = signal(1.5);
  const tick = setInterval(
    () => remaining.set(Math.max(0, Math.ceil((props.deadline - Date.now()) / 100) / 10)),
    100,
  );
  cleanup(() => clearInterval(tick));
  return (
    <Text
      style={{
        fontSize: FONT_SIZES.secondary,
        lineHeight: theme().terminal ? 16 : 20,
        color: theme().surfaces.floating.foregrounds.text,
        fontVariant: ['tabular-nums'],
      }}
    >
      {remaining().toFixed(1)} s
    </Text>
  );
}

function Action(props: { icon: IconName; label: string; press(): void }) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      emphasis="bare"
      surface="floating"
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      onPress={props.press}
      style={{
        width: 32,
        height: 32,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon
        name={props.icon}
        size={16}
        color={resolveButtonRecipe(theme(), { emphasis: 'bare', surface: 'floating' }).iconColor}
      />
    </Button>
  );
}

export function RelayBar(props: {
  sessionId: string | null;
  compact?: boolean;
  open(): boolean;
  editor: Editor | null;
  edit(kind?: 'quick' | 'call'): void;
  release(note?: string | null): void;
}) {
  const host = useHost();
  const { sessionId } = props;
  const callText = computed(() => isCallTextActive(realtime.session(), realtime.state()));
  const state = signal<RelayState>({ kind: 'idle' });
  const relay = sessionId
    ? (() => {
        const client = host.session(sessionId, 'voice_relay');
        return createRelay({
          change: state.set,
          prepare: async (raw) => (await dictationPreferences.polishTranscript(raw)).text,
          journal: createRelayJournal({
            load: () => loadDraft(client),
            save: (revision, text) => saveDraft(client, revision, { text }),
            pending: () => pendingSends(client),
            recover: (id) => recoverSend(client, id),
            restore: (id, revision) => restoreSend(client, id, revision),
            dismiss: (id) => dismissSend(client, id),
            async reserve(revision) {
              const observed = await host.query('agent', 'observe', { sessionId });
              return reserveSend(client, revision, steerSelection(observed));
            },
            async confirm(id) {
              return roomResult<Output<'agent', 'send'>>((await confirmSend(client, id)).reply);
            },
          }),
          stop: (delivery) =>
            stopRelay(delivery, {
              async retract(expectedRevision) {
                const { reply } = await host.control('editQueue', {
                  sessionId,
                  expectedRevision,
                  edit: { kind: 'retract', messageId: delivery.messageId },
                });
                return roomResult<Output<'agent', 'editQueue'>>(reply);
              },
              work: () =>
                host.query('agent', 'work', {
                  sessionId,
                  target: { kind: 'message', messageId: delivery.messageId },
                }),
              async stop(runId) {
                const { reply } = await host.control('stop', { sessionId, runId });
                if (!roomResult<Output<'agent', 'stop'>>(reply).requested)
                  throw Error(tr('Could not stop the response.'));
              },
            }),
        });
      })()
    : null;
  void relay?.resume();
  const checking = computed(() => state().kind === 'checking');
  const unresolved = computed(() => {
    const s = state();
    return s.kind === 'pending' ? s : null;
  });
  const preview = computed(() => {
    const s = state();
    return s.kind === 'preview' ? s : null;
  });
  const phase = signal<'idle' | 'starting' | 'recording' | 'finishing'>('idle');
  const text = signal('');
  const reviewing = signal(false);
  effect(() => {
    if (!reviewing()) return;
    if (state().kind === 'sending' || state().kind === 'error') {
      reviewing.set(false);
      props.release();
      return;
    }
    cleanup(
      keymap.bind('enter', () => void relay?.confirm(), { when: 'always', overFocused: true }),
    );
  });
  let composing = false;
  effect(() => {
    if (props.editor?.kind === 'call' && !callText()) {
      props.release();
    }
  });
  effect(() => {
    const editor = props.editor;
    reviewing.set(false);
    if (!editor || checking()) return;
    if (editor.kind === 'call' && !untracked(callText)) {
      props.release();
      return;
    }
    const liveTyping = editor.kind === 'call';
    if (!liveTyping && (untracked(busy) || untracked(phase) !== 'idle')) {
      props.release();
      return;
    }
    relay?.pause();
    composing = false;
    const initial = untracked(state);
    text.set(
      editor.kind === 'note'
        ? editor.initial
        : liveTyping
          ? ''
          : initial.kind === 'preview' || initial.kind === 'error'
            ? initial.text
            : '',
    );
    cleanup(keymap.bind('escape', cancel, { when: 'always', overFocused: true }));
  });
  function cancel() {
    const editor = props.editor;
    props.release();
    if (editor?.kind !== 'note' && editor?.kind !== 'call') void relay?.cancel();
  }
  function submit() {
    const editor = props.editor;
    if (!editor || composing) return;
    if (editor.kind === 'note') return props.release(text());
    if (editor.kind === 'call') {
      if (!callText()) {
        props.release();
        return;
      }
      const trimmed = text().trim();
      if (!trimmed) return;
      void realtime.sendText(trimmed);
      props.release();
      return;
    }
    if (busy() || !relay) return;
    if (!text().trim()) return;
    void relay.confirm(text());
    props.release();
  }
  let recording: ReturnType<typeof native.messageDictation> | undefined;
  const abort = () => {
    recording?.cancel();
    recording = undefined;
    phase.set('idle');
  };
  effect(() => {
    if (!props.open()) {
      abort();
      relay?.pause();
    }
  });
  cleanup(() => {
    abort();
    relay?.dispose();
    props.release();
  });
  const dictate = async () => {
    if (!relay) return;
    relay.pause();
    try {
      if (!recording) {
        const mic = native.messageDictation();
        recording = mic;
        phase.set('starting');
        const connection = await dictationPreferences.recordingConnection();
        if (recording !== mic) return;
        const started = await mic.start(connection, true);
        if (recording !== mic) return;
        if (started) phase.set('recording');
        else abort();
      } else if (phase() === 'recording') {
        const mic = recording;
        phase.set('finishing');
        const raw = await mic.finish();
        if (recording !== mic) return;
        recording = undefined;
        phase.set('idle');
        if (!raw.trim()) throw Error(tr('No speech detected'));
        void relay.preview(raw, true);
      }
    } catch (reason) {
      abort();
      relay.dictationFailed(localizeDictationError(reason));
    }
  };
  const mic = () =>
    !!relay && supportsDictation() && dictationPreferences.enabled() && !reviewing() && !callText();
  function busy() {
    return (
      checking() || !!unresolved() || state().kind === 'sending' || state().kind === 'preparing'
    );
  }
  const promptLabel = () => (callText() ? tr('Message live call') : tr('Quick reply'));
  const label = () => {
    const s = state();
    if (s.kind === 'sent') return s.delivery.kind === 'queued' ? tr('Retract or stop') : tr('Stop');
    if (s.kind === 'error') return tr(s.message);
    if (s.kind === 'checking') return tr('Loading…');
    if (s.kind === 'pending') return tr('Delivery not confirmed. Check status before retrying.');
    if (s.kind === 'preparing') return s.raw;
    if (s.kind === 'sending') return tr('Sending…');
    return promptLabel();
  };
  const summary = () => {
    const s = state();
    if (s.kind === 'preview') return s.text;
    if (s.kind === 'sent')
      return s.stop === 'failed' ? tr('Could not retract the message.') : tr('Sent');
    return label();
  };
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const inputStyle = () => ({
    fontSize: isTouch() ? 16 : FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : isTouch() ? 22 : 20,
  });
  const fgText = () => theme().surfaces.floating.foregrounds.text;
  const stopping = () => {
    const s = state();
    return s.kind === 'sent' && s.stop === 'busy';
  };
  return (
    <View
      style={{
        flexShrink: 0,
        marginTop: props.compact ? 2 : 10,
        borderRadius: controlRadius,
        backgroundColor: withAlpha(fgText(), 0.07),
        paddingHorizontal: 8,
        paddingVertical: 4,
        gap: 2,
      }}
    >
      <If when={unresolved()}>
        <Text style={{ ...captionStyle(), ...singleLineText, color: fgText(), paddingLeft: 4 }}>
          {unresolved()!.text}
        </Text>
      </If>
      <If when={preview() && props.editor?.kind !== 'note' && props.editor?.kind !== 'call'}>
        <Text
          style={{
            ...captionStyle(),
            color: fgText(),
            paddingLeft: 4,
            paddingTop: 4,
            ...singleLineText,
          }}
        >
          {tr('Raw')} · {preview()!.raw}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4, minHeight: 32 }}>
        <If when={props.editor && !reviewing() && !checking()}>
          <Each of={[props.editor!]} key={(editor) => editor}>
            {(editor) => (
              <WorkbenchInput
                autoFocus
                holdToDictate={false}
                value={text()}
                onChange={({ value }) => text.set(value)}
                placeholder={
                  editor().kind === 'note'
                    ? tr('Add a note (optional)')
                    : editor().kind === 'call'
                      ? tr('Message live call')
                      : tr('Quick reply')
                }
                onCompositionChange={({ composing: active }) => {
                  composing = active;
                }}
                onSubmit={submit}
                submitBehavior="submit"
                style={{ ...inputStyle(), flex: 1, color: fgText(), paddingHorizontal: 4 }}
              />
            )}
          </Each>
          <If when={props.editor?.kind === 'quick' && !!relay && text().trim()}>
            <Action
              icon="eye"
              label={tr('Preview')}
              press={() => {
                reviewing.set(true);
                void relay?.preview(text());
              }}
            />
          </If>
          <Action icon="close" label={tr('Cancel')} press={cancel} />
          <Action
            icon={props.editor?.kind === 'note' ? 'check' : 'send'}
            label={props.editor?.kind === 'note' ? tr('Confirm') : tr('Send')}
            press={submit}
          />
        </If>
        <If when={!props.editor && phase() !== 'idle'}>
          <Text style={{ ...bodyStyle(), color: fgText(), flex: 1 }}>
            {phase() === 'finishing' ? tr('Transcribing…') : tr('Recording')}
          </Text>
          <Action icon="close" label={tr('Cancel dictation')} press={abort} />
          <If when={phase() === 'recording'}>
            <Action icon="check" label={tr('Finish and transcribe')} press={dictate} />
          </If>
        </If>
        <If when={(!props.editor || reviewing() || checking()) && phase() === 'idle'}>
          <Button
            emphasis="bare"
            surface="floating"
            disabled={!callText() && busy()}
            accessibilityLabel={promptLabel()}
            tooltip={
              <Tooltip
                content={(() => {
                  const key = realtime.preferences().typing;
                  return key ? keymap.label(key) : undefined;
                })()}
              />
            }
            onPress={() => {
              if (reviewing()) {
                relay?.pause();
                reviewing.set(false);
              } else props.edit(callText() ? 'call' : 'quick');
            }}
            style={{
              flex: 1,
              flexDirection: 'column',
              alignItems: 'flex-start',
              justifyContent: 'center',
              paddingHorizontal: 4,
              paddingVertical: 6,
            }}
          >
            <Text
              style={{
                ...bodyStyle(),
                ...(preview() ? {} : singleLineText),
                color: fgText(),
                flexShrink: 1,
                fontWeight: preview() ? '500' : '400',
              }}
            >
              {summary()}
            </Text>
          </Button>
          <If when={unresolved()}>
            <Action
              icon="copy"
              label={tr('Copy')}
              press={() => void writeClipboardText(unresolved()!.text).catch(reportClipboardError)}
            />
            <Action icon="refresh" label={tr('Check status')} press={() => void relay?.resume()} />
            <Action icon="close" label={tr('Dismiss')} press={cancel} />
          </If>
          <If when={state().kind === 'sent' && !!relay}>
            <Button
              emphasis="bare"
              surface="floating"
              disabled={stopping()}
              onPress={() => void relay?.stop()}
            >
              <Text style={{ ...bodyStyle(), color: fgText() }}>{label()}</Text>
            </Button>
          </If>
          <If when={mic() && !busy()}>
            <Action icon="mic" label={tr('Dictate a message')} press={dictate} />
          </If>
          <If when={state().kind === 'error' || state().kind === 'preparing' || preview()}>
            <Action
              icon="close"
              label={state().kind === 'error' ? tr('Dismiss') : tr('Cancel')}
              press={cancel}
            />
          </If>
          <If when={preview()}>
            <Button
              emphasis="bare"
              surface="floating"
              onPress={() => {
                props.release();
                void relay?.confirm();
              }}
              accessibilityLabel={tr('Send now')}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                backgroundColor: withAlpha(fgText(), 0.09),
                paddingHorizontal: 8,
                height: 32,
              }}
            >
              <If
                when={preview()!.deadline !== null}
                else={<Text style={{ ...captionStyle(), color: fgText() }}>{tr('Confirm')}</Text>}
              >
                <Countdown deadline={preview()!.deadline!} />
              </If>
              <Icon
                name="send"
                size={15}
                color={
                  resolveButtonRecipe(theme(), { emphasis: 'bare', surface: 'floating' }).iconColor
                }
              />
            </Button>
          </If>
        </If>
      </View>
    </View>
  );
}
