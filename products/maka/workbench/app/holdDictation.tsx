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

import { host } from 'maka/host';
import {
  cleanup,
  context,
  effect,
  keymap,
  lifecycle,
  signal,
  Text,
  View,
  type GestureResponderEvent,
  type KeyEvent,
  type JSX,
} from 'nsh';
import { realtime } from './bakaRealtime';
import { dictationPreferences, supportsDictation } from './dictationPreferences';
import {
  createHoldDictationMachine,
  hasActiveHoldDictation,
  isHoldTargetEligible,
  setHoldDictationActive,
  type HoldDictationSelection,
} from './holdDictationCore';
import { hasActiveInlineDictation, localizeDictationError } from './InlineDictation';
import { LoadingIndicator } from './Loading';
import {
  holdDictationWindowContext,
  registerFallbackHoldDictationBridge,
  registerHostHoldDictationBridge,
} from '../../../../plugins/shared/ui/holdDictationBridge.ts';
import { tr } from './locale';
import { toast } from './toastStore';
import {
  createStreamingDictationTracker,
  emptyLiveDictationPreview,
  elapsedDictationSeconds,
  slicePreviewTailForViewport,
  type LiveDictationPreview,
} from './streamingDictationCore';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  resolveFloatingSurfaceStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export { hasActiveHoldDictation, holdDictationWindowContext };

export function isHoldDictationListeningEnabled(): boolean {
  return (
    supportsDictation() &&
    dictationPreferences.enabled() &&
    (dictationPreferences.holdToDictate() || !!realtime.preferences().hold)
  );
}

type Recording = Pick<ReturnType<typeof host.messageDictation>, 'level' | 'cancel' | 'finish'> & {
  start(): Promise<boolean>;
  nextEvent?: () => Promise<unknown | null>;
};

export type HoldOverlayPhase = 'idle' | 'starting' | 'recording' | 'transcribing';

export interface HoldDictationTarget {
  readonly?: () => boolean;
  masked?: () => boolean;
  disabled?: () => boolean;
  composing?: () => boolean;
  scrollable?: () => boolean;
  selection?: () => HoldDictationSelection | null;
  captureSnapshot(): unknown;
  insertText(text: string, snapshot: unknown): boolean | Promise<boolean>;
}

const CAPSULE_HEIGHT = 38;
const BAR_COUNT = 16;

function errorMessage(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

function createHoldDictationController() {
  const overlayPhase = signal<HoldOverlayPhase>('idle');
  const levels = signal<number[]>(Array<number>(BAR_COUNT).fill(0));
  const seconds = signal(0);
  const livePreview = signal<LiveDictationPreview>(emptyLiveDictationPreview());
  const streamTracker = createStreamingDictationTracker({ maxChars: 240 });
  let quickLauncher = false;

  let activeTarget: HoldDictationTarget | null = null;
  let capturedSnapshot: unknown = null;
  let recorder: Recording | null = null;
  let pollTimer: ReturnType<typeof setInterval> | undefined;
  let escapeUnbind: (() => void) | undefined;
  let sessionToken = 0;

  const stopPolling = () => {
    if (pollTimer !== undefined) {
      clearInterval(pollTimer);
      pollTimer = undefined;
    }
  };

  const unbindEscape = () => {
    escapeUnbind?.();
    escapeUnbind = undefined;
  };

  const resetOverlay = () => {
    stopPolling();
    unbindEscape();
    recorder?.cancel();
    recorder = null;
    activeTarget = null;
    capturedSnapshot = null;
    streamTracker.rollback();
    livePreview.set(streamTracker.reset());
    seconds.set(0);
    levels.set(Array<number>(BAR_COUNT).fill(0));
    overlayPhase.set('idle');
    setHoldDictationActive(false);
  };

  const isTargetEligible = (target: HoldDictationTarget | null): boolean => {
    if (!target || !supportsDictation()) return false;
    return isHoldTargetEligible({
      enabled: isHoldDictationListeningEnabled(),
      readonly: target.readonly?.(),
      masked: target.masked?.(),
      disabled: target.disabled?.(),
      composing: target.composing?.(),
      hasActiveDictation: hasActiveInlineDictation(),
    });
  };

  const openRecorder = (quickLauncher: boolean): Recording => {
    const native = host.messageDictation();
    return {
      start: async () =>
        native.start(await dictationPreferences.recordingConnection(), quickLauncher),
      level: () => native.level(),
      nextEvent: () => native.nextEvent(),
      cancel: () => native.cancel(),
      finish: () => native.finish(),
    };
  };

  const showError = (reason: unknown) => {
    const localized = localizeDictationError(reason);
    const message = typeof localized === 'string' ? localized : errorMessage(localized);
    if (message) toast.show({ tone: 'danger', message });
  };

  const machine = createHoldDictationMachine({
    isEligible: () => isTargetEligible(activeTarget),
    getSelection: () => activeTarget?.selection?.() ?? null,
    onCancelPending: () => {
      activeTarget = null;
      capturedSnapshot = null;
    },
    onStartRecording: () => {
      const target = activeTarget;
      if (!target) {
        machine.cancel();
        return;
      }
      const token = ++sessionToken;
      const isQuickLauncher = quickLauncher;
      capturedSnapshot = target.captureSnapshot();
      setHoldDictationActive(true);
      seconds.set(0);
      levels.set(Array<number>(BAR_COUNT).fill(0));
      overlayPhase.set('starting');
      unbindEscape();
      escapeUnbind = keymap.bind(
        'escape',
        () => {
          machine.keyDown('Escape');
        },
        { when: 'always', overFocused: true },
      );

      void (async () => {
        let native: Recording;
        try {
          native = openRecorder(isQuickLauncher);
        } catch (reason) {
          if (token !== sessionToken) return;
          machine.cancel();
          showError(reason);
          return;
        }
        if (token !== sessionToken || machine.phase() !== 'recording') {
          native.cancel();
          return;
        }
        recorder = native;
        try {
          const started = await native.start();
          if (token !== sessionToken || recorder !== native) {
            native.cancel();
            return;
          }
          if (!started) {
            machine.cancel();
            return;
          }
          if (machine.phase() !== 'recording') {
            native.cancel();
            resetOverlay();
            return;
          }
          const began = Date.now();
          livePreview.set(streamTracker.reset());
          overlayPhase.set('recording');
          if (native.nextEvent) {
            void (async () => {
              while (token === sessionToken && recorder === native) {
                let raw: unknown;
                try {
                  raw = await native.nextEvent!();
                } catch {
                  break;
                }
                if (token !== sessionToken || recorder !== native) break;
                if (raw === null || raw === undefined) break;
                const updated = streamTracker.applyRaw(raw);
                if (updated) {
                  livePreview.set(updated);
                  if (updated.finalized || updated.cancelled) break;
                }
              }
            })();
          }
          let sampling = false;
          pollTimer = setInterval(async () => {
            if (sampling || token !== sessionToken || recorder !== native) return;
            sampling = true;
            try {
              const level = await native.level();
              if (token !== sessionToken || recorder !== native || overlayPhase() !== 'recording') {
                return;
              }
              seconds.set(elapsedDictationSeconds(began, Date.now()));
              if (level < 0) {
                stopPolling();
                machine.pointerUp();
              } else {
                levels.set([...levels().slice(1), level]);
              }
            } catch (reason) {
              if (token === sessionToken && recorder === native) {
                machine.cancel();
                showError(reason);
              }
            } finally {
              sampling = false;
            }
          }, 90);
        } catch (reason) {
          if (token !== sessionToken) return;
          machine.cancel();
          showError(reason);
        }
      })();
    },
    onStopAndTranscribe: () => {
      const token = sessionToken;
      const native = recorder;
      const target = activeTarget;
      const snapshot = capturedSnapshot;
      stopPolling();
      unbindEscape();
      if (!native || !target || overlayPhase() === 'starting') {
        sessionToken += 1;
        resetOverlay();
        machine.finishTranscription();
        return;
      }
      overlayPhase.set('transcribing');
      void (async () => {
        try {
          const rawText = await native.finish();
          if (token !== sessionToken) return;
          if (!rawText.trim()) {
            toast.show({ tone: 'info', message: tr('No speech detected') });
          } else {
            // Hold-to-dictate targets arbitrary inputs without guaranteed single-step
            // undo back to rawText, so insert rawText immediately without blocking.
            const inserted = await target.insertText(rawText, snapshot);
            if (!inserted) {
              toast.show({
                tone: 'warning',
                message: tr('Draft changed. Dictation: {text}', { text: rawText }),
              });
            }
          }
        } catch (reason) {
          if (token === sessionToken) showError(reason);
        } finally {
          if (token === sessionToken) {
            recorder = null;
            resetOverlay();
            machine.finishTranscription();
          }
        }
      })();
    },
    onCancelRecording: () => {
      sessionToken += 1;
      resetOverlay();
    },
  });

  return {
    overlayPhase,
    active: () => overlayPhase() !== 'idle',
    levels,
    seconds,
    livePreview,
    shortcutDown(target: HoldDictationTarget, hostWindowId: string) {
      if (machine.phase() !== 'idle') return false;
      activeTarget = target;
      quickLauncher = hostWindowId === 'quick-launcher';
      if (machine.shortcutDown()) return true;
      activeTarget = null;
      return false;
    },
    pointerDown(
      target: HoldDictationTarget,
      event: GestureResponderEvent,
      targetWidth: number,
      hostWindowId: string,
    ) {
      if (!supportsDictation() || !dictationPreferences.holdToDictate()) return;
      if (machine.phase() !== 'idle') return;
      activeTarget = target;
      quickLauncher = hostWindowId === 'quick-launcher';
      const armed = machine.pointerDown({
        pointerType: event.pointerType,
        pageX: event.pageX,
        pageY: event.pageY,
        locationX: event.locationX,
        locationY: event.locationY,
        targetWidth,
        scrollable: target.scrollable?.(),
        modifiers: event.modifiers,
        nowMs: Date.now(),
      });
      if (!armed) activeTarget = null;
    },
    pointerMove(target: HoldDictationTarget, event: GestureResponderEvent) {
      if (activeTarget !== target) return;
      machine.pointerMove({ pageX: event.pageX, pageY: event.pageY });
    },
    pointerUp(target: HoldDictationTarget) {
      if (activeTarget !== target) return;
      machine.pointerUp();
    },
    pointerCancel(target: HoldDictationTarget) {
      if (activeTarget !== target) return;
      machine.pointerCancel();
    },
    keyDown(target: HoldDictationTarget, key: string) {
      if (activeTarget !== target) return;
      machine.keyDown(key);
    },
    blur(target: HoldDictationTarget) {
      if (activeTarget !== target) return;
      machine.blur();
    },
    cancelPendingOrRecording(target: HoldDictationTarget) {
      if (activeTarget !== target) return;
      const phase = machine.phase();
      if (phase === 'pending' || phase === 'recording') {
        machine.cancel();
        activeTarget = null;
      }
    },
    detach(target: HoldDictationTarget) {
      if (activeTarget !== target) return;
      machine.cancel();
      activeTarget = null;
    },
    cancelAll() {
      machine.cancel();
      activeTarget = null;
    },
  };
}

const symbol = Symbol.for('maka.dictation.hold');
const globals = globalThis as Record<
  symbol,
  ReturnType<typeof createHoldDictationController> | undefined
>;

export const holdDictation = (globals[symbol] ??= createHoldDictationController());

export function bindHoldDictationTarget(target: HoldDictationTarget, enabled?: () => boolean) {
  let width = 0;
  let held = '';
  const hostWindowId = holdDictationWindowContext();
  if (enabled) {
    let wasEnabled = false;
    effect(() => {
      const next = enabled() && (!realtime.preferences().hold || lifecycle() === 'active');
      if (wasEnabled && !next) holdDictation.cancelPendingOrRecording(target);
      wasEnabled = next;
    });
  }
  cleanup(() => holdDictation.detach(target));
  return {
    onLayout(event: { bounds: { size: { width: number } } }) {
      width = event.bounds.size.width;
    },
    onTouchStartCapture(event: GestureResponderEvent) {
      holdDictation.pointerDown(target, event, width, hostWindowId);
    },
    onTouchMoveCapture(event: GestureResponderEvent) {
      holdDictation.pointerMove(target, event);
    },
    onTouchEndCapture() {
      holdDictation.pointerUp(target);
    },
    onTouchCancelCapture() {
      holdDictation.pointerCancel(target);
    },
    shortcut: () => realtime.preferences().hold,
    onKeyDown(event: KeyEvent) {
      const shortcut = realtime.preferences().hold;
      if (!shortcut || event.repeat || event.isComposing || !event.defaultPrevented) return;
      const { platform, control, shift, alt } = event.modifiers;
      const pressed = [
        platform && 'cmd',
        control && 'ctrl',
        alt && 'alt',
        shift && 'shift',
        event.key.toLowerCase(),
      ]
        .filter(Boolean)
        .join('+');
      if (pressed !== shortcut) return;
      if (holdDictation.shortcutDown(target, hostWindowId)) held = event.key;
    },
    onKeyUp(event: KeyEvent) {
      if (!held || event.key !== held) return;
      held = '';
      if (event.cancelled) holdDictation.pointerCancel(target);
      else holdDictation.pointerUp(target);
    },
    onBlur() {
      held = '';
      holdDictation.blur(target);
    },
    onKeyPress(key: string) {
      holdDictation.keyDown(target, key);
    },
  };
}

export function registerWorkbenchHoldDictation(): () => void {
  return registerHostHoldDictationBridge({
    isHoldDictationListeningEnabled,
    bindHoldDictationTarget,
  });
}

registerFallbackHoldDictationBridge({
  isHoldDictationListeningEnabled,
  bindHoldDictationTarget,
});

export function DictationContent(): JSX.Element {
  const theme = () => useResolvedTheme();
  const { overlayPhase: phase, seconds, levels, livePreview: currentPreview } = holdDictation;
  const label = () => {
    switch (phase()) {
      case 'starting':
        return tr('Preparing microphone…');
      case 'transcribing':
        return tr('Transcribing…');
      default:
        return tr('Recording');
    }
  };
  const elapsed = () => Math.floor(seconds() / 60) + ':' + String(seconds() % 60).padStart(2, '0');
  const hasLivePreview = () =>
    (phase() === 'recording' || phase() === 'transcribing') && currentPreview().hasText;
  // Use a fixed capsule width while previewing so short initial phrases or switching to
  // transcribing never self-lock the text budget narrow or cause horizontal width jitter.
  const capsulePreviewWidth = 420;
  const previewTextBudgetPx = capsulePreviewWidth - 24;
  const visiblePreview = () =>
    slicePreviewTailForViewport(currentPreview().stableText, currentPreview().unstableTail, {
      widthPx: previewTextBudgetPx,
      fontSizePx: FONT_SIZES.secondary,
      maxLines: 2,
    });

  return (
    <View
      testID="hold-dictation-capsule"
      accessibilityElementsHidden
      style={{
        ...resolveFloatingSurfaceStyle(theme(), { padding: 0 }),
        flexDirection: 'column',
        alignItems: hasLivePreview() ? 'stretch' : 'center',
        width: hasLivePreview() ? capsulePreviewWidth : undefined,
        minHeight: CAPSULE_HEIGHT,
        borderRadius: resolveThemeNominalRadius(theme(), hasLivePreview() ? 14 : PILL),
        padding: 0,
        paddingHorizontal: 12,
        paddingVertical: hasLivePreview() ? 8 : 0,
        gap: hasLivePreview() ? 6 : 0,
      }}
    >
      <If when={hasLivePreview()}>
        <View testID="hold-dictation-live-preview">
          <Text
            testID="hold-dictation-live-text"
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: 19,
              color: theme().colors.text,
            }}
          >
            <If when={visiblePreview().stableText.length > 0}>
              <Text testID="hold-dictation-preview-stable" style={{ color: theme().colors.text }}>
                {visiblePreview().stableText}
              </Text>
            </If>
            <If when={visiblePreview().unstableTail.length > 0}>
              <Text
                testID="hold-dictation-preview-unstable"
                style={{ color: theme().colors.muted }}
              >
                {visiblePreview().unstableTail}
              </Text>
            </If>
          </Text>
        </View>
      </If>
      <View
        testID="hold-dictation-status-bar"
        style={{
          flexDirection: 'row',
          flexWrap: hasLivePreview() ? 'wrap' : 'nowrap',
          alignItems: 'center',
          columnGap: 8,
          rowGap: 4,
          minHeight: hasLivePreview() ? 24 : CAPSULE_HEIGHT,
          paddingVertical: hasLivePreview() ? 2 : 0,
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            flexShrink: 0,
          }}
        >
          <If when={phase() === 'recording'}>
            <View
              testID="hold-dictation-dot"
              style={{
                width: 8,
                height: 8,
                borderRadius: 4,
                backgroundColor: theme().colors.danger,
              }}
            />
          </If>
          <If when={phase() === 'starting' || phase() === 'transcribing'}>
            <LoadingIndicator size={13} label={label()} />
          </If>
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              fontWeight: FONT_WEIGHTS.medium,
              color: theme().colors.text,
            }}
          >
            {label()}
          </Text>
          <If when={phase() === 'recording'}>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                color: theme().colors.muted,
                fontVariant: ['tabular-nums'],
              }}
            >
              {elapsed()}
            </Text>
            <View
              testID="hold-dictation-waveform"
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 2,
                height: 18,
                overflow: 'hidden',
              }}
            >
              {() =>
                levels().map((v) => (
                  <View
                    style={{
                      width: 2,
                      height: Math.max(3, Math.round(v * 16)),
                      borderRadius: 1,
                      backgroundColor: theme().colors.danger,
                    }}
                  />
                ))
              }
            </View>
          </If>
        </View>
        <If when={phase() === 'recording'}>
          <Text
            testID="hold-dictation-hint"
            style={{
              fontSize: FONT_SIZES.small,
              lineHeight: 16,
              color: theme().colors.secondary,
              flexShrink: 1,
              minWidth: 0,
            }}
          >
            {tr('Release to insert · Esc to cancel')}
          </Text>
        </If>
      </View>
    </View>
  );
}
