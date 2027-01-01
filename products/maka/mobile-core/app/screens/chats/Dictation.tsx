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
  computed,
  createMotion,
  effect,
  lifecycle,
  platform,
  reduceMotion,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { AlertDialog } from 'nsh/base';
import { AppSettings } from 'nsh/mobile';
import { Speech, type SpeechSession } from 'nsh-extra';
import { iosDictation } from 'maka/ios';
import { languagePreference, tr } from '../../locale';
import {
  cachedHostDictationPolicy,
  canAttemptHostPolish,
  dictationSource,
  polishMobileDictation,
  subscribeHostDictationPolicy,
} from '../../state/dictation';
import {
  buildSpeechStartOptions,
  dictationErrorKey,
  dictationHostChangeAction,
  dictationLifecycleAction,
  resolveDictationLang,
} from '../../state/dictationPolicy';
import { dictationLanguagePreference } from '../../state/preferences';
import { motion, type } from '../../theme/tokens';
import { Icon } from '../../ui';

type Session = Pick<SpeechSession, 'stop' | 'abort'>;
type Recording =
  | { phase: 'starting'; ownerKey: string; session?: Session; cloud?: boolean; generation?: number }
  | {
      phase: 'listening' | 'finishing';
      ownerKey: string;
      session: Session;
      generation?: number;
      text: string;
      cloud: boolean;
    }
  | {
      phase: 'polishing';
      ownerKey: string;
      generation: number;
      text: string;
      cloud: boolean;
    };

function isCurrentSession(current: Recording | null, session: Session): boolean {
  return Boolean(current && 'session' in current && current.session === session);
}

export function createDictation(
  rootId: string,
  sessionOwner: () => string | undefined,
  hostGeneration: () => number | undefined,
  append: (text: string) => void,
  report: (message: string) => void,
) {
  // Memoize owner by value so upstream signal updates (such as composer draft
  // edits during polishing) that keep the same owner key never re-run cleanup.
  const owner = computed(() => sessionOwner());
  const recording = signal<Recording | null>(null);
  function cancel() {
    const current = recording();
    recording.set(null);
    if (current && 'session' in current) current.session?.abort();
  }

  function flushPolishingRaw(target: Extract<Recording, { phase: 'polishing' }>) {
    if (recording() !== target) return;
    recording.set(null);
    if (owner() !== target.ownerKey) return;
    append(target.text);
  }

  // Recording cleanup is bound strictly to the memoized conversation owner
  // (switching chats or disabling dictation), never to Host pool or draft churn.
  effect(() => {
    owner();
    return cancel;
  });

  // Live Host dictation policy subscription is completely decoupled from
  // recording cleanup so Host connect/disconnect never aborts local capture.
  effect(() => {
    cleanup(subscribeHostDictationPolicy(rootId, hostGeneration()));
  });

  // App background/inactive transitions cancel active microphone capture,
  // while polishing fails open immediately so recognized text is never lost.
  effect(() => {
    const state = lifecycle();
    const current = untracked(recording);
    const action = dictationLifecycleAction(current, state);
    if (action === 'flush-raw' && current?.phase === 'polishing') {
      untracked(() => flushPolishingRaw(current));
    } else if (action === 'cancel') {
      untracked(cancel);
    }
  });

  // Host generation changes fail-open any in-flight polish and cancel only
  // Host-bound cloud recordings; on-device offline dictation stays uninterrupted.
  effect(() => {
    const gen = hostGeneration();
    const current = untracked(recording);
    const action = dictationHostChangeAction(current, gen);
    if (action === 'flush-raw' && current?.phase === 'polishing') {
      untracked(() => flushPolishingRaw(current));
    } else if (action === 'cancel') {
      untracked(cancel);
    }
  });

  async function completeTranscript(ownerKey: string, rawText: string, cloud: boolean) {
    const trimmed = rawText.trim();
    if (!trimmed) {
      recording.set(null);
      report(tr('No speech detected.'));
      return;
    }
    const gen = hostGeneration();
    if (gen === undefined || !canAttemptHostPolish(rootId, gen, trimmed)) {
      recording.set(null);
      if (owner() !== ownerKey) return;
      append(trimmed);
      return;
    }
    const polishing: Extract<Recording, { phase: 'polishing' }> = {
      phase: 'polishing',
      ownerKey,
      generation: gen,
      text: trimmed,
      cloud,
    };
    recording.set(polishing);
    const finalText = await polishMobileDictation(rootId, gen, trimmed);
    if (recording() !== polishing) return;
    recording.set(null);
    if (owner() !== ownerKey) return;
    append(finalText);
  }

  async function requestSettings(description: string) {
    const { action } = await AlertDialog.show({
      title: tr('Dictation'),
      description,
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'settings', label: tr('Open Settings') },
      ],
    });
    if (action !== 'settings') return;
    try {
      if ((await AppSettings.open()).opened) return;
    } catch (cause) {
      console.warn('Could not open settings', cause);
    }
    report(tr('Could not read or update settings.'));
  }

  async function start() {
    const ownerKey = owner();
    if (recording() || ownerKey === undefined || lifecycle() !== 'active') return;
    const pending: Recording = { phase: 'starting', ownerKey };
    recording.set(pending);
    const initialGen = hostGeneration();
    let source: Awaited<ReturnType<typeof dictationSource>>;
    try {
      source = await dictationSource(rootId, initialGen);
    } catch {
      if (recording() === pending) {
        recording.set(null);
        report(
          tr('DeepSeek dictation is unavailable. Check the connection in {section}.', {
            section: tr('Models & Connections'),
          }),
        );
      }
      return;
    }
    if (recording() !== pending) return;
    if (owner() !== ownerKey || lifecycle() !== 'active') return cancel();

    const listen = (session: Session, cloud: boolean, gen?: number) => {
      const current = recording();
      if (current?.phase !== 'starting' || current.session !== session) return;
      if (owner() !== ownerKey) return cancel();
      recording.set({
        session,
        ownerKey,
        phase: 'listening',
        generation: gen,
        text: '',
        cloud,
      });
    };
    if (source && initialGen !== undefined) {
      let session: ReturnType<typeof iosDictation.open> | undefined;
      let text: string;
      try {
        const opened = iosDictation.open(rootId, initialGen, source.connectionId, source.revision);
        session = opened;
        recording.set({
          session,
          ownerKey,
          phase: 'starting',
          cloud: true,
          generation: initialGen,
        });
        text = (await opened.run(() => listen(opened, true, initialGen))).trim();
      } catch (cause) {
        const current = recording();
        if (!current || (session ? !isCurrentSession(current, session) : current !== pending))
          return;
        recording.set(null);
        if (owner() !== ownerKey) return;
        const error = cause instanceof Error ? cause.message : String(cause);
        if (error === 'not-allowed' && session)
          void requestSettings(tr('Allow microphone access in iOS Settings to dictate.'));
        else if (error === 'not-allowed') report(tr('Access denied.'));
        else if (error === 'no-speech') report(tr('No speech detected.'));
        else if (error === 'limit') report(tr('Recording exceeded two minutes and was discarded.'));
        else if (error === 'transcribe')
          report(tr('DeepSeek transcription failed. The recording won’t be resent.'));
        else report(tr('Dictation stopped. Try again.'));
        return;
      }
      if (!isCurrentSession(recording(), session)) return;
      if (owner() !== ownerKey) return cancel();
      await completeTranscript(ownerKey, text, true);
      return;
    }

    const lang = resolveDictationLang({
      preference: dictationLanguagePreference(),
      hostLanguage: cachedHostDictationPolicy(rootId, hostGeneration())?.language,
      appLanguage: languagePreference(),
    });
    const startOptions = buildSpeechStartOptions(lang);
    let session: SpeechSession;
    try {
      session = startOptions ? Speech.start(startOptions) : Speech.start();
    } catch {
      recording.set(null);
      report(tr(dictationErrorKey('unavailable', platform.os)));
      return;
    }
    recording.set({ session, ownerKey, phase: 'starting', cloud: false });
    session.on('start', () => listen(session, false));
    session.on('result', ({ text }) => {
      const current = recording();
      if (
        current &&
        (current.phase === 'listening' || current.phase === 'finishing') &&
        current.session === session
      ) {
        recording.set({ ...current, text });
      }
    });
    session.on('end', ({ text, error }) => {
      if (!isCurrentSession(recording(), session)) return;
      if (owner() !== ownerKey) {
        recording.set(null);
        return;
      }
      if (error) {
        recording.set(null);
        const message = tr(dictationErrorKey(error, platform.os));
        if (platform.os === 'ios' && error === 'not-allowed') void requestSettings(message);
        else report(message);
      } else {
        void completeTranscript(ownerKey, text, false);
      }
    });
  }

  function finish() {
    const current = recording();
    if (current?.phase !== 'listening') return;
    if (current.ownerKey !== owner() || lifecycle() !== 'active') return cancel();
    recording.set({ ...current, phase: 'finishing' });
    current.session.stop();
  }

  const active = computed(() => !!recording());
  return { recording, active, start, cancel, finish };
}

function status(current: Recording) {
  if (current.phase === 'starting') return tr('Starting dictation…');
  if (current.phase === 'polishing') return tr('Polishing dictation…');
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
