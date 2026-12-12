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

import { computed, effect, lifecycle, signal, Text, token, untracked, View } from 'nsh';
import { Speech, type SpeechSession } from 'nsh-extra';
import { tr } from '../../locale';
import { type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, Icon } from '../../ui';

type Recording = {
  session: SpeechSession;
  phase: 'starting' | 'listening' | 'finishing';
  text: string;
};

export function createDictation(
  generation: () => number | undefined,
  append: (text: string) => void,
  report: (message: string) => void,
) {
  const recording = signal<Recording | null>(null);
  function cancel() {
    const current = recording();
    recording.set(null);
    current?.session.abort();
  }
  const owner = computed(() => (lifecycle() === 'background' ? undefined : generation()));
  effect(() => {
    owner();
    return cancel;
  });

  // Only react to the transition: permission sheets may still be dismissing
  // when Speech reports its first start.
  effect(() => {
    if (lifecycle() === 'inactive' && untracked(recording)?.phase === 'listening') {
      untracked(cancel);
    }
  });

  function start() {
    if (recording() || owner() === undefined || lifecycle() !== 'active') return;
    const session = Speech.start();
    recording.set({ session, phase: 'starting', text: '' });
    session.on('start', () => {
      if (recording()?.session === session)
        recording.set({ session, phase: 'listening', text: '' });
    });
    session.on('result', ({ text }) => {
      const current = recording();
      if (current?.session === session) recording.set({ ...current, text });
    });
    session.on('end', ({ text, error }) => {
      if (recording()?.session !== session) return;
      recording.set(null);
      if (error === 'not-allowed') {
        report(tr('Allow microphone and speech recognition access in iOS Settings to dictate.'));
      } else if (error === 'no-speech' || (!error && !text.trim())) {
        report(tr('No speech detected.'));
      } else if (error === 'audio-capture' || error === 'failed') {
        report(tr('Dictation stopped. Try again.'));
      } else if (error) {
        report(tr('On-device dictation is unavailable. You can still type.'));
      } else {
        append(text.trim());
      }
    });
  }

  function finish() {
    const current = recording();
    if (current?.phase !== 'listening') return;
    recording.set({ ...current, phase: 'finishing' });
    current.session.stop();
  }

  const active = computed(() => !!recording());
  return { recording, active, start, cancel, finish };
}

type Dictation = ReturnType<typeof createDictation>;

export function DictationButton(props: { dictation: Dictation; disabled: boolean }) {
  const { active } = props.dictation;
  let pressed: boolean | undefined;
  return (
    <Button
      accessibilityLabel={active() ? tr('Cancel dictation') : tr('Dictate message')}
      disabled={props.disabled && !active()}
      onPressDown={() => {
        pressed = active();
      }}
      onPress={() => {
        const down = pressed;
        pressed = undefined;
        if (down !== undefined && down !== active()) return;
        if (active()) props.dictation.cancel();
        else props.dictation.start();
      }}
      hitSlop={4}
      activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
      style={{
        width: 36,
        height: 36,
        borderRadius: 18,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon name={active() ? 'close' : 'mic'} color={token('glass-foreground')} size={20} />
    </Button>
  );
}

export function DictationRow(props: { dictation: Dictation }) {
  return (
    <If when={props.dictation.recording()}>
      {(current) => (
        <View
          style={{
            ...glassSurfaceStyle(22),
            flexDirection: 'row',
            alignItems: 'center',
            marginBottom: 6,
            paddingLeft: 16,
          }}
        >
          <Text
            style={{
              ...type.subheadline,
              flex: 1,
              color: token('glass-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {current().phase === 'starting'
              ? tr('Starting dictation…')
              : current().phase === 'finishing'
                ? tr('Finishing dictation…')
                : current().text || tr('Listening…')}
          </Text>
          <Button
            accessibilityLabel={tr('Finish dictation')}
            disabled={current().phase !== 'listening'}
            onPress={props.dictation.finish}
            activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
            style={{
              width: 44,
              height: 44,
              borderRadius: 22,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="check" size={20} color={token('glass-accent')} />
          </Button>
        </View>
      )}
    </If>
  );
}
