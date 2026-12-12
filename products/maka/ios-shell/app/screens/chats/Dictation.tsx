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
import { iosDictation } from 'maka/ios';
import { dictationSource } from '../../state/dictation';
import { tr } from '../../locale';
import { motion, type } from '../../theme/tokens';
import { Icon } from '../../ui';

type Session = Pick<SpeechSession, 'stop' | 'abort'>;
type Recording =
  | { phase: 'starting'; session?: Session }
  | {
      phase: 'listening' | 'finishing';
      session: Session;
      generation: number;
      text: string;
      cloud: boolean;
    };

export function createDictation(
  rootId: string,
  generation: () => number | undefined,
  append: (text: string) => void,
  report: (message: string) => void,
) {
  const recording = signal<Recording | null>(null);
  function cancel() {
    const current = recording();
    recording.set(null);
    current?.session?.abort();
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

  async function start() {
    const id = owner();
    if (recording() || id === undefined || lifecycle() !== 'active') return;
    const pending = { phase: 'starting' } as const;
    recording.set(pending);
    let source: Awaited<ReturnType<typeof dictationSource>>;
    try {
      source = await dictationSource(rootId, id);
    } catch {
      if (recording() === pending) {
        recording.set(null);
        report(tr('DeepSeek dictation is unavailable. Check the connection in General.'));
      }
      return;
    }
    if (recording() !== pending) return;
    if (owner() !== id || lifecycle() !== 'active') return cancel();

    const listen = (session: Session, cloud: boolean) => {
      const current = recording();
      if (current?.phase !== 'starting' || current.session !== session) return;
      if (owner() !== id) return cancel();
      recording.set({ session, phase: 'listening', generation: id, text: '', cloud });
    };
    if (source) {
      let session: ReturnType<typeof iosDictation.open> | undefined;
      let text: string;
      try {
        const opened = iosDictation.open(rootId, id, source.connectionId, source.revision);
        session = opened;
        recording.set({ session, phase: 'starting' });
        text = (await opened.run(() => listen(opened, true))).trim();
      } catch (cause) {
        const current = recording();
        if (!current || (session ? current.session !== session : current !== pending)) return;
        recording.set(null);
        if (owner() !== id) return;
        const error = cause instanceof Error ? cause.message : String(cause);
        if (error === 'not-allowed')
          report(tr('Allow microphone access in iOS Settings to dictate.'));
        else if (error === 'no-speech') report(tr('No speech detected.'));
        else if (error === 'limit') report(tr('Recording exceeded two minutes and was discarded.'));
        else if (current.phase === 'finishing')
          report(tr('DeepSeek transcription failed. The recording won’t be resent.'));
        else report(tr('Dictation stopped. Try again.'));
        return;
      }
      if (recording()?.session !== session) return;
      if (owner() !== id) return cancel();
      recording.set(null);
      if (text) append(text);
      else report(tr('No speech detected.'));
      return;
    }
    let session: SpeechSession;
    try {
      session = Speech.start();
    } catch {
      recording.set(null);
      report(tr('On-device dictation is unavailable. You can still type.'));
      return;
    }
    recording.set({ session, phase: 'starting' });
    session.on('start', () => listen(session, false));
    session.on('result', ({ text }) => {
      const current = recording();
      if (current?.session === session && current.phase !== 'starting')
        recording.set({ ...current, text });
    });
    session.on('end', ({ text, error }) => {
      if (recording()?.session !== session) return;
      recording.set(null);
      if (owner() !== id) return;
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
    if (current.generation !== owner() || lifecycle() !== 'active') return cancel();
    recording.set({ ...current, phase: 'finishing' });
    current.session.stop();
  }

  const active = computed(() => !!recording());
  return { recording, active, start, cancel, finish };
}

function status(current: Recording) {
  if (current.phase === 'starting') return tr('Starting dictation…');
  if (current.phase === 'finishing')
    return current.cloud ? tr('Transcribing with DeepSeek…') : tr('Finishing dictation…');
  return current.cloud ? tr('Recording for DeepSeek…') : tr('Listening…');
}

export function DictationStatus(props: { recording: Recording }) {
  const fade = reduceMotion()
    ? undefined
    : createMotion({ enter: 'fadeIn', duration: motion.fast });
  const transcript = () => (props.recording.phase === 'listening' ? props.recording.text : '');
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
        {status(props.recording)}
      </Text>
      <If when={transcript()}>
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
          {transcript()}
        </Text>
      </If>
    </View>
  );
}
