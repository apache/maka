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
  computed,
  createMotion,
  effect,
  reduceMotion,
  lifecycle,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { Speech, type SpeechSession } from 'nsh-extra';
import { tr } from '../../locale';
import { motion, type } from '../../theme/tokens';
import { Icon } from '../../ui';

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

export function DictationStatus(props: { recording: Recording }) {
  const fade = reduceMotion()
    ? undefined
    : createMotion({ enter: 'fadeIn', duration: motion.fast });
  const status = () =>
    props.recording.phase === 'starting'
      ? tr('Starting dictation…')
      : props.recording.phase === 'finishing'
        ? tr('Finishing dictation…')
        : tr('Listening…');
  return (
    <View
      style={{
        ...fade?.style,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        marginTop: 4,
        marginRight: 10,
      }}
    >
      <Icon name="mic" color={token('glass-destructive')} size={16} />
      <Text
        style={{
          ...type.subheadlineMedium,
          color: token('glass-foreground'),
          flexShrink: 1,
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {status()}
      </Text>
      <If when={props.recording.phase === 'listening' && props.recording.text}>
        <Text
          style={{
            ...type.subheadline,
            flex: 1,
            minWidth: 0,
            color: token('glass-muted'),
            numberOfLines: 1,
            textOverflow: 'ellipsis-start',
          }}
        >
          {props.recording.text}
        </Text>
      </If>
    </View>
  );
}
