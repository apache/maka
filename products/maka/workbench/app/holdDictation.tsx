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
  Overlay,
  signal,
  Text,
  View,
  type GestureResponderEvent,
  type JSX,
} from 'nsh';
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
import { tr } from './locale';
import { toast } from './toastStore';
import {
  createStreamingDictationTracker,
  emptyLiveDictationPreview,
  elapsedDictationSeconds,
  slicePreviewTailForViewport,
  type LiveDictationPreview,
} from './streamingDictationCore';
import { C, floatingStyle, fontSizes, PILL, radius } from './ui';

export { hasActiveHoldDictation };

/** Identifies which window hosts an input so the floating capsule mounts in the same window. */
export const holdDictationWindowContext = context<string>('main');

export function isHoldDictationListeningEnabled(): boolean {
  return (
    supportsDictation() && dictationPreferences.enabled() && dictationPreferences.holdToDictate()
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
  const anchor = signal<{ x: number; y: number } | null>(null);
  const windowId = signal<string>('main');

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
    anchor.set(null);
    seconds.set(0);
    levels.set(Array<number>(BAR_COUNT).fill(0));
    overlayPhase.set('idle');
    setHoldDictationActive(false);
  };

  const isTargetEligible = (target: HoldDictationTarget | null): boolean => {
    if (!target || !supportsDictation()) return false;
    return isHoldTargetEligible({
      enabled: dictationPreferences.enabled() && dictationPreferences.holdToDictate(),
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
    onStartRecording: (pos) => {
      const target = activeTarget;
      if (!target) {
        machine.cancel();
        return;
      }
      const token = ++sessionToken;
      const isQuickLauncher = windowId() === 'quick-launcher';
      capturedSnapshot = target.captureSnapshot();
      setHoldDictationActive(true);
      anchor.set(pos);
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
    anchor,
    windowId,
    pointerDown(
      target: HoldDictationTarget,
      event: GestureResponderEvent,
      targetWidth: number,
      hostWindowId: string,
    ) {
      if (!supportsDictation()) return;
      if (machine.phase() !== 'idle') return;
      activeTarget = target;
      windowId.set(hostWindowId);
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
  const hostWindowId = holdDictationWindowContext();
  if (enabled) {
    let wasEnabled = false;
    effect(() => {
      const next = enabled();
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
    onBlur() {
      holdDictation.blur(target);
    },
    onKeyPress(key: string) {
      holdDictation.keyDown(target, key);
    },
  };
}

export function HoldDictationCapsule(props: {
  phase: () => HoldOverlayPhase;
  levels: () => number[];
  seconds: () => number;
  preview?: () => LiveDictationPreview;
  testID?: string;
}): JSX.Element {
  const label = () => {
    switch (props.phase()) {
      case 'starting':
        return tr('Preparing microphone…');
      case 'transcribing':
        return tr('Transcribing…');
      default:
        return tr('Recording');
    }
  };
  const elapsed = () =>
    Math.floor(props.seconds() / 60) + ':' + String(props.seconds() % 60).padStart(2, '0');
  const currentPreview = () => props.preview?.() ?? emptyLiveDictationPreview();
  const hasLivePreview = () =>
    (props.phase() === 'recording' || props.phase() === 'transcribing') && currentPreview().hasText;
  // Use a fixed capsule width while previewing so short initial phrases or switching to
  // transcribing never self-lock the text budget narrow or cause horizontal width jitter.
  const capsulePreviewWidth = 420;
  const previewTextBudgetPx = capsulePreviewWidth - 24;
  const visiblePreview = () =>
    slicePreviewTailForViewport(currentPreview().stableText, currentPreview().unstableTail, {
      widthPx: previewTextBudgetPx,
      fontSizePx: fontSizes.secondary,
      maxLines: 2,
    });

  return (
    <View
      testID={props.testID ?? 'hold-dictation-capsule'}
      accessibilityElementsHidden
      style={{
        ...floatingStyle(),
        flexDirection: 'column',
        alignItems: hasLivePreview() ? 'stretch' : 'center',
        width: hasLivePreview() ? capsulePreviewWidth : undefined,
        minHeight: CAPSULE_HEIGHT,
        borderRadius: hasLivePreview() ? radius(14) : radius(PILL),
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
              fontSize: fontSizes.secondary,
              lineHeight: 19,
              color: C.text,
            }}
          >
            <If when={visiblePreview().stableText.length > 0}>
              <Text testID="hold-dictation-preview-stable" style={{ color: C.text }}>
                {visiblePreview().stableText}
              </Text>
            </If>
            <If when={visiblePreview().unstableTail.length > 0}>
              <Text testID="hold-dictation-preview-unstable" style={{ color: C.muted }}>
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
          <If when={props.phase() === 'recording'}>
            <View
              testID="hold-dictation-dot"
              style={{ width: 8, height: 8, borderRadius: 4, backgroundColor: C.danger }}
            />
          </If>
          <If when={props.phase() === 'starting' || props.phase() === 'transcribing'}>
            <LoadingIndicator size={13} label={label()} />
          </If>
          <Text style={{ fontSize: fontSizes.secondary, fontWeight: '500', color: C.text }}>
            {label()}
          </Text>
          <If when={props.phase() === 'recording'}>
            <Text style={{ fontSize: fontSizes.small, color: C.muted }}>{elapsed()}</Text>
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
                props.levels().map((v) => (
                  <View
                    style={{
                      width: 2,
                      height: Math.max(3, Math.round(v * 16)),
                      borderRadius: 1,
                      backgroundColor: C.danger,
                    }}
                  />
                ))
              }
            </View>
          </If>
        </View>
        <If when={props.phase() === 'recording'}>
          <Text
            testID="hold-dictation-hint"
            style={{
              fontSize: fontSizes.small,
              lineHeight: 16,
              color: C.secondary,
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

export function HoldDictationOverlay(props: { windowId?: string }): JSX.Element {
  const targetWindow = props.windowId ?? 'main';

  effect(() => {
    if (supportsDictation()) {
      void dictationPreferences.initialize().catch(() => {});
    }
  });

  const shown = () =>
    holdDictation.overlayPhase() !== 'idle' &&
    holdDictation.windowId() === targetWindow &&
    holdDictation.anchor() !== null;

  const anchorBounds = () => {
    const point = holdDictation.anchor()!;
    return {
      origin: { x: Math.round(point.x), y: Math.round(point.y) },
      size: { width: 1, height: 1 },
    };
  };

  return (
    <If when={shown()}>
      <Overlay
        anchor={anchorBounds()}
        placement="top"
        align="center"
        offset={18}
        margin={12}
        focusable={false}
        style={{ pointerEvents: 'none' }}
      >
        <HoldDictationCapsule
          phase={holdDictation.overlayPhase}
          levels={holdDictation.levels}
          seconds={holdDictation.seconds}
          preview={holdDictation.livePreview}
        />
      </Overlay>
    </If>
  );
}
