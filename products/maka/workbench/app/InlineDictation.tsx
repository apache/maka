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

import { dictationPreferences } from './dictationPreferences';
import { hasActiveHoldDictation } from './holdDictationCore';
import { host } from 'maka/host';
import { platform, signal, View, Text } from 'nsh';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr, type MessageKey } from './locale';
import {
  Button,
  FONT_SIZES,
  PILL,
  resolveComposerIconSlotStyle,
  resolveInteractiveSurfaceTextColors,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { ComposerShelfStatus } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import type { ComposerEditor } from './ComposerEditor';
import { errorMessage } from './text';
import {
  applyPolishedSpan,
  createPolishEpochTracker,
  dictateIntoDraft,
  shouldPolishDictationOnFinish,
  speechEndpoint,
} from './composerDictation';
import {
  createStreamingDictationTracker,
  emptyLiveDictationPreview,
  elapsedDictationSeconds,
  slicePreviewTailForViewport,
  type LiveDictationPreview,
} from './streamingDictationCore';

type Attachment = {
  quickLauncher?: boolean;
  editor(): ComposerEditor | null;
  draft(): string;
  quotes?(): readonly QuoteRef[];
  selection(): { start: number; end: number };
  active(): boolean;
  send(text: string, previous: string): void;
  error(reason: unknown): void;
};
type Phase = 'idle' | 'starting' | 'recording' | 'paused' | 'upload' | 'retry' | 'insert';
const sessions = new Map<string, ReturnType<typeof controller>>();
const polishEpochs = createPolishEpochTracker();
const authorizing = signal(false);

const NATIVE_DICTATION_ERROR_KEYS = {
  'dictation.error.selected_microphone_unavailable':
    'dictation.error.selected_microphone_unavailable',
  'dictation.error.microphone_in_use': 'dictation.error.microphone_in_use',
  'dictation.error.microphone_start_failed': 'dictation.error.microphone_start_failed',
  'dictation.error.microphone_permission_denied': 'dictation.error.microphone_permission_denied',
  'dictation.error.already_active': 'dictation.error.already_active',
  'dictation.error.chat_window_required': 'dictation.error.chat_window_required',
  'dictation.error.app_bundle_required': 'dictation.error.app_bundle_required',
  'dictation.error.model_connection_required': 'dictation.error.model_connection_required',
  'dictation.error.off': 'dictation.error.off',
  'dictation.error.macos_required': 'dictation.error.macos_required',
  'dictation.error.no_microphone': 'dictation.error.no_microphone',
  'dictation.error.no_audio_recorded': 'dictation.error.no_audio_recorded',
} as const satisfies Record<string, MessageKey>;

export function microphonePermissionKey() {
  return platform.os === 'windows'
    ? 'dictation.error.microphone_permission_denied_windows'
    : 'dictation.error.microphone_permission_denied';
}

export function hasActiveInlineDictation(): boolean {
  for (const session of sessions.values()) {
    if (session.listening()) return true;
  }
  return false;
}

export function localizeDictationError(reason: unknown): unknown {
  const raw = reason instanceof Error ? reason.message : typeof reason === 'string' ? reason : null;
  if (raw === 'dictation.error.microphone_permission_denied') return tr(microphonePermissionKey());
  if (raw && raw in NATIVE_DICTATION_ERROR_KEYS) {
    return tr(NATIVE_DICTATION_ERROR_KEYS[raw as keyof typeof NATIVE_DICTATION_ERROR_KEYS]);
  }
  return reason;
}

export type Recording = Pick<
  ReturnType<typeof host.messageDictation>,
  'level' | 'cancel' | 'finish'
> & {
  start(): Promise<boolean>;
  nextEvent?: () => Promise<unknown | null>;
};
export function attachDictation(
  id: string,
  attachment: Attachment,
  open: () => Recording = () => {
    const native = host.messageDictation();
    return {
      start: async () =>
        native.start(await dictationPreferences.recordingConnection(), attachment.quickLauncher),
      level: () => native.level(),
      nextEvent: () => native.nextEvent(),
      cancel: () => native.cancel(),
      finish: () => native.finish(),
    };
  },
) {
  const state = sessions.get(id) ?? controller(id, open);
  state.attach(attachment);
  return state;
}

function controller(id: string, open: () => Recording) {
  const phase = signal<Phase>('idle');
  const levels = signal(Array<number>(28).fill(0));
  const seconds = signal(0);
  const error = signal('');
  const permission = signal<'request' | 'settings' | null>(null);
  const refreshPermission = (status = host.dictationMicrophoneStatus()) => {
    permission.set(
      status === 'granted' || status === 'checkOnStart'
        ? null
        : status === 'notDetermined'
          ? 'request'
          : 'settings',
    );
  };
  let view: Attachment | null = null;
  let recorder: Recording | null = null;
  let timer: ReturnType<typeof setInterval> | undefined;
  let sendOnFinish = false;
  let expected = '';
  let range = { start: 0, end: 0 };
  const pendingText = signal('');
  const livePreview = signal<LiveDictationPreview>(emptyLiveDictationPreview());
  const streamTracker = createStreamingDictationTracker();
  let streamGeneration = 0;
  const stopTimer = () => {
    clearInterval(timer);
    timer = undefined;
  };
  const cancel = () => {
    polishEpochs.bump(id);
    streamGeneration += 1;
    stopTimer();
    recorder?.cancel();
    recorder = null;
    streamTracker.rollback();
    livePreview.set(streamTracker.reset());
    pendingText.set('');
    error.set('');
    permission.set(null);
    phase.set('idle');
    sessions.delete(id);
  };
  const api = {
    phase,
    listening: () => phase() !== 'idle' && phase() !== 'retry',
    levels,
    livePreview,
    hasLivePreview: () =>
      (phase() === 'recording' || phase() === 'paused' || phase() === 'upload') &&
      livePreview().hasText,
    pendingText,
    seconds,
    error,
    cancel,
    permission,
    refreshPermission,
    authorizing,
    dismissPermission() {
      permission.set(null);
      view?.editor()?.focus();
    },
    async authorize() {
      const original = view;
      if (!original || !permission() || authorizing()) return;
      original.editor()?.focus();
      authorizing.set(true);
      try {
        await host.authorizeDictationMicrophone();
        if (view === original && permission()) {
          const status = host.dictationMicrophoneStatus();
          // Windows opens Settings without reporting whether desktop mic access changed.
          if (status !== 'checkOnStart') refreshPermission(status);
        }
      } catch (reason) {
        if (view === original && permission()) {
          const key = reason instanceof Error ? reason.message : reason;
          if (key === 'dictation.error.app_bundle_required') permission.set(null);
          original.error(localizeDictationError(reason));
        }
      } finally {
        authorizing.set(false);
      }
    },
    startFromComposer() {
      if (
        !view ||
        (phase() !== 'idle' && phase() !== 'retry') ||
        view.editor()?.composing() ||
        hasActiveHoldDictation()
      )
        return;
      if (phase() === 'retry') cancel();
      refreshPermission();
      if (permission()) view.editor()?.focus();
      else if (!authorizing()) void api.start();
    },
    attach(next: Attachment) {
      view = next;
    },
    detach() {
      view = null;
      if (!['upload', 'retry', 'insert'].includes(phase())) {
        cancel();
        polishEpochs.clear(id);
      }
    },
    async start() {
      if (
        !view ||
        (phase() !== 'idle' && phase() !== 'retry') ||
        view.editor()?.composing() ||
        hasActiveHoldDictation()
      )
        return;
      if (phase() === 'retry') cancel();
      let native: Recording;
      try {
        native = open();
      } catch (reason) {
        view.error(localizeDictationError(reason));
        return;
      }
      polishEpochs.bump(id);
      recorder = native;
      sessions.set(id, api);
      sendOnFinish = false;
      expected = view.draft();
      range = { ...view.selection() };
      phase.set('starting');
      try {
        const started = await native.start();
        if (recorder !== native) return;
        if (!started) {
          cancel();
          return;
        }
        const began = Date.now();
        const generation = ++streamGeneration;
        livePreview.set(streamTracker.reset());
        seconds.set(0);
        levels.set(Array<number>(28).fill(0));
        phase.set('recording');
        if (native.nextEvent) {
          void (async () => {
            while (recorder === native && streamGeneration === generation) {
              let raw: unknown;
              try {
                raw = await native.nextEvent!();
              } catch {
                break;
              }
              if (recorder !== native || streamGeneration !== generation) break;
              if (raw === null || raw === undefined) break;
              const updated = streamTracker.applyRaw(raw);
              if (updated) {
                livePreview.set(updated);
                if (updated.finalized || updated.cancelled) break;
              }
            }
          })();
        }
        const endpoint = view?.quickLauncher ? speechEndpoint(began) : null;
        let sampling = false;
        timer = setInterval(async () => {
          if (sampling) return;
          sampling = true;
          let level: number;
          try {
            level = await native.level();
          } catch (reason) {
            if (recorder === native && phase() === 'recording') {
              cancel();
              view?.error(localizeDictationError(reason));
            }
            return;
          } finally {
            sampling = false;
          }
          if (recorder !== native || phase() !== 'recording') return;
          seconds.set(elapsedDictationSeconds(began, Date.now()));
          const action = endpoint?.(Date.now(), level);
          if (action === 'finish') void api.finish(false);
          else if (action === 'cancel') cancel();
          else if (level < 0) {
            stopTimer();
            phase.set('paused');
          } else levels.set([...levels().slice(1), level]);
        }, 90);
      } catch (reason) {
        if (recorder === native) {
          cancel();
          const key = reason instanceof Error ? reason.message : reason;
          if (
            view &&
            !view.quickLauncher &&
            key === 'dictation.error.microphone_permission_denied'
          ) {
            if (host.dictationMicrophoneStatus() === 'checkOnStart') permission.set('settings');
            else refreshPermission();
            if (permission()) {
              view.editor()?.focus();
              return;
            }
          }
          view?.error(localizeDictationError(reason));
        }
      }
    },
    async finish(send = sendOnFinish) {
      const native = recorder;
      if (!native || !['recording', 'paused', 'retry'].includes(phase())) return;
      stopTimer();
      sendOnFinish = send;
      phase.set('upload');
      const original = view;
      const quotes = original?.quotes?.();
      try {
        const rawText = await native.finish();
        if (recorder !== native) return;
        if (!rawText.trim()) {
          cancel();
          view?.error(tr('No speech detected'));
          return;
        }
        pendingText.set(rawText);
        const editor = original?.editor();
        const stillLive = () =>
          original !== null && original === view && original.active() && recorder === native;
        if (editor && original && original === view && original.active()) {
          const insertRange = { ...range };
          const expectedBefore = expected;
          const result = await dictateIntoDraft(
            editor,
            expectedBefore,
            insertRange,
            async () => rawText,
            stillLive,
          );
          if (recorder !== native) return;
          if (!result && original === view && original.active()) {
            const message =
              expectedBefore.slice(0, insertRange.start) +
              rawText +
              expectedBefore.slice(insertRange.end);
            cancel();
            if (send) {
              if (original.quotes?.() === quotes) original.send(message, expectedBefore);
              return;
            }
            if (!shouldPolishDictationOnFinish(send, editor.undoableReplace === true)) {
              return;
            }
            const epoch = polishEpochs.bump(id);
            // Apply post-processing asynchronously as a second undoable edit so rawText
            // lands immediately (zero loss) and Cmd+Z reverts cleanly to rawText.
            void dictationPreferences.polishTranscript(rawText).then((polished) => {
              if (!polishEpochs.isCurrent(id, epoch)) return;
              if (!polished.polished || polished.text === rawText) return;
              void applyPolishedSpan(
                editor,
                expectedBefore,
                insertRange,
                rawText,
                polished.text,
                () => polishEpochs.isCurrent(id, epoch) && original === view && original.active(),
              ).catch(() => {});
            });
            return;
          }
        }
        // Manual confirmation keeps the raw transcript verbatim in pendingText
        // so the only copy of rawText is never overwritten in place.
        phase.set('insert');
      } catch (reason) {
        if (recorder === native) {
          // Capture errors have no saved WAV to retry; only transcription can be retried.
          if (
            [
              'dictation.error.no_audio_recorded',
              'dictation.error.no_microphone',
              'dictation.error.microphone_start_failed',
              'dictation.error.microphone_in_use',
              'dictation.error.selected_microphone_unavailable',
              'dictation.error.microphone_permission_denied',
            ].includes(errorMessage(reason))
          ) {
            cancel();
            view?.error(localizeDictationError(reason));
            return;
          }
          const localized = localizeDictationError(reason);
          error.set(typeof localized === 'string' ? localized : errorMessage(localized));
          phase.set('retry');
          view?.editor()?.focus();
        }
      }
    },
    async insert() {
      if (!view?.active() || phase() !== 'insert') return;
      const editor = view.editor();
      if (!editor) return;
      // Invalidate any in-flight background polish so manual confirmation cannot be overwritten.
      polishEpochs.bump(id);
      const textToInsert = pendingText();
      const result = await dictateIntoDraft(
        editor,
        view.draft(),
        view.selection(),
        async () => textToInsert,
        () => !!view?.active(),
      );
      if (!result) cancel();
    },
  };
  return api;
}

export function dictationRetryStatus(
  state: ReturnType<typeof attachDictation> | null,
): ComposerShelfStatus | null {
  if (!state || state.phase() !== 'retry') return null;
  return {
    tone: 'danger',
    message: tr('Transcription failed'),
    detail: state.error() || undefined,
    action: {
      label: tr('Retry transcription'),
      primary: true,
      onPress: () => void state.finish(false),
    },
    onDismiss: state.cancel,
  };
}

export function DictationLivePreview(props: {
  state: Pick<ReturnType<typeof attachDictation>, 'phase' | 'livePreview'>;
  compact?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const preview = () => props.state.livePreview();
  const finalizing = () => props.state.phase() === 'upload';
  const fontSize = props.compact ? FONT_SIZES.small : FONT_SIZES.secondary;
  const maxLines = props.compact ? 2 : 3;
  const horizontalPadding = 2;
  const textWidth = signal(props.compact ? 440 : 540);
  const visible = () =>
    slicePreviewTailForViewport(preview().stableText, preview().unstableTail, {
      widthPx: textWidth(),
      fontSizePx: fontSize,
      maxLines,
    });
  return (
    <View
      testID="dictation-live-preview"
      accessibilityLabel={tr('Live transcript')}
      onLayout={({ bounds }) => {
        const available = bounds.size.width - horizontalPadding * 2 - (finalizing() ? 22 : 0);
        if (available > 120) textWidth.set(available);
      }}
      style={{
        flexDirection: 'row',
        alignItems: 'flex-start',
        gap: 8,
        paddingHorizontal: horizontalPadding,
        paddingVertical: props.compact ? 2 : 4,
      }}
    >
      <If when={finalizing()}>
        <View
          style={{
            width: 14,
            height: 20,
            alignItems: 'center',
            justifyContent: 'center',
            flexShrink: 0,
          }}
        >
          <LoadingIndicator size={11} label={tr('Transcribing…')} />
        </View>
      </If>
      <Text
        testID="dictation-live-text"
        style={{
          flex: 1,
          minWidth: 0,
          fontSize,
          lineHeight: props.compact ? 18 : 20,
          color: theme().colors.text,
        }}
      >
        <If when={visible().stableText.length > 0}>
          <Text testID="dictation-preview-stable" style={{ color: theme().colors.text }}>
            {visible().stableText}
          </Text>
        </If>
        <If when={visible().unstableTail.length > 0}>
          <Text testID="dictation-preview-unstable" style={{ color: theme().colors.muted }}>
            {visible().unstableTail}
          </Text>
        </If>
      </Text>
    </View>
  );
}

export function DictationBar(props: { state: ReturnType<typeof attachDictation> }) {
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const iconSlot = () => resolveComposerIconSlotStyle(theme(), { touch: isTouch() });
  const sheetText = () => resolveInteractiveSurfaceTextColors(theme(), 'sheet');
  const pressedText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'sheet', { backdrop: theme().colors.pressed });
  const s = props.state;
  const label = () => {
    switch (s.phase()) {
      case 'starting':
        return tr('Preparing microphone…');
      case 'upload':
        return tr('Transcribing…');
      case 'insert':
        return tr('Transcript ready');
      case 'paused':
        return tr('Recording finished');
      default:
        return tr('Recording');
    }
  };
  const seconds = () =>
    Math.floor(s.seconds() / 60) + ':' + String(s.seconds() % 60).padStart(2, '0');
  const action = (name: 'close' | 'check' | 'refresh' | 'send', title: string, run: () => void) => (
    <Button
      emphasis={name === 'send' ? 'primary' : name === 'close' ? 'quiet' : 'default'}
      surface="sheet"
      fill={name === 'close' || name === 'send' ? undefined : theme().colors.pressed}
      pressScale="icon"
      accessibilityLabel={title}
      tooltip={title}
      onPress={run}
      style={{
        ...iconSlot(),
        minHeight: iconSlot().height,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), PILL),
      }}
    >
      <Icon
        name={name}
        color={
          name === 'send'
            ? theme().colors.onAction
            : name === 'close'
              ? sheetText().secondary
              : pressedText().secondary
        }
        size={15}
      />
    </Button>
  );
  return (
    <View
      style={{
        flex: 1,
        minWidth: 0,
        height: iconSlot().height,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
      }}
    >
      <View style={iconSlot()}>
        <If when={s.phase() === 'recording'}>
          <View
            testID="recording-dot"
            style={{ width: 8, height: 8, borderRadius: 4, backgroundColor: theme().colors.danger }}
          />
        </If>
        <If when={s.phase() === 'upload' || s.phase() === 'starting'}>
          <LoadingIndicator size={14} label={label()} />
        </If>
      </View>
      <Text style={{ fontSize: FONT_SIZES.secondary, color: theme().colors.secondary }}>
        {label()}
      </Text>
      <If when={s.phase() === 'recording' || s.phase() === 'paused'}>
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            color: theme().colors.muted,
            fontVariant: ['tabular-nums'],
          }}
        >
          {seconds()}
        </Text>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 2,
            height: 24,
            flexShrink: 1,
            overflow: 'hidden',
          }}
        >
          {Array.from({ length: 28 }, (_, i) => (
            <View
              style={{
                width: 2,
                borderRadius: 1,
                height: 2 + 20 * s.levels()[i],
                backgroundColor: theme().colors.secondary,
              }}
            />
          ))}
        </View>
      </If>
      <If when={s.phase() === 'insert'} else={<View style={{ flex: 1 }} />}>
        <Text
          style={{
            flex: 1,
            minWidth: 0,
            color: theme().colors.muted,
            fontSize: FONT_SIZES.small,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {s.pendingText()}
        </Text>
      </If>
      {action('close', tr('Cancel dictation'), s.cancel)}
      <If when={s.phase() === 'recording' || s.phase() === 'paused' || s.phase() === 'upload'}>
        <View
          style={{
            flexDirection: 'row',
            gap: 8,
            flexShrink: 0,
            visibility: s.phase() === 'upload' ? 'hidden' : 'visible',
          }}
        >
          {action('check', tr('Finish and transcribe'), () => void s.finish(false))}
          {action('send', tr('Transcribe and send'), () => void s.finish(true))}
        </View>
      </If>
      <If when={s.phase() === 'insert'}>
        {action('check', tr('Insert transcript'), () => void s.insert())}
      </If>
    </View>
  );
}
