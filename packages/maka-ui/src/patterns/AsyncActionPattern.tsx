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

import { cleanup, signal, Text, View, type JSX, type ViewStyle } from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { useResolvedTheme, useUiShared } from '../runtime/context.tsx';
import { Button } from '../components/Button.tsx';
import { Callout } from '../components/Feedback.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  clampProgress,
  createAsyncActionController,
  type AsyncActionProgressReporter,
  type AsyncActionStatus,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import {
  resolveAsyncProgressRecipe,
  toControlSurface,
  toFeedbackSurface,
  type PatternSurface,
} from './recipes.ts';
import type { ButtonEmphasis, ButtonSize, ButtonTone } from '../components/recipes.ts';

export type AsyncActionPatternProps = {
  readonly label: string;
  readonly icon?: string;
  readonly emphasis?: ButtonEmphasis;
  readonly tone?: ButtonTone;
  readonly size?: ButtonSize;
  readonly surface?: PatternSurface;
  readonly disabled?: boolean;
  /**
   * Uncontrolled async task handler: automatically manages running/succeeded/failed states,
   * 300ms delayed / 500ms min-hold width-locked loading, progress updates, and in-place retry.
   */
  readonly onRun?: (reporter: AsyncActionProgressReporter) => Promise<unknown> | unknown;
  /** Optional controlled state overrides (for external stores or deterministic fixtures). */
  readonly status?: AsyncActionStatus;
  readonly loading?: boolean;
  /** Determinate progress ratio in `0..1`. */
  readonly progress?: number | null;
  readonly statusMessage?: string | null;
  readonly workingMessage?: string;
  readonly error?: string | null;
  readonly errorTitle?: string;
  readonly retryLabel?: string;
  readonly onRetry?: () => void;
  readonly onDismissError?: () => void;
  readonly secondaryActions?: readonly TaskAction[];
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly buttonTestID?: string;
  readonly style?: ViewStyle;
};

/**
 * Layer 4 Async Action Task Pattern wrapping a width-locked `Button` (300ms delayed / 500ms
 * minimum-hold spinner), optional determinate progress bar with `tabular-nums`, and in-place
 * failure recovery `Callout` with retry.
 */
export function AsyncActionPattern(props: AsyncActionPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const surface = () => props.surface ?? 'panel';
  const smallSize = () => theme().typography.fontSizes.small;

  const internalSnapshot = signal({
    status: 'idle' as AsyncActionStatus,
    loading: false,
    progress: null as number | null,
    statusMessage: null as string | null,
    error: null as string | null,
  });

  const controller = createAsyncActionController({
    action: async (reporter) => props.onRun?.(reporter),
    // Layer 3 Button already manages the 300ms delay / 500ms min-hold spinner via useDelayedLoading.
    trackSpinner: false,
    onChange: (snap) => {
      internalSnapshot.set({
        status: snap.status,
        loading: snap.loading,
        progress: snap.progress,
        statusMessage: snap.statusMessage,
        error: snap.error,
      });
    },
  });

  cleanup(() => controller.dispose());

  const effectiveStatus = (): AsyncActionStatus => {
    if (props.status !== undefined) return props.status;
    if (props.loading) return 'running';
    if (props.error) return 'failed';
    return internalSnapshot().status;
  };

  const isLoading = () =>
    props.loading !== undefined
      ? Boolean(props.loading)
      : props.status !== undefined
        ? props.status === 'running'
        : internalSnapshot().loading;

  const progressValue = () =>
    clampProgress(props.progress !== undefined ? props.progress : internalSnapshot().progress);

  const messageText = () =>
    props.statusMessage !== undefined ? props.statusMessage : internalSnapshot().statusMessage;

  const errorText = () => (props.error !== undefined ? props.error : internalSnapshot().error);

  const progressRecipe = () => resolveAsyncProgressRecipe(theme(), surface(), effectiveStatus());

  const triggerRun = () => {
    if (props.onRun) {
      void controller.run();
    } else if (props.onRetry) {
      props.onRetry();
    }
  };

  const triggerRetry = () => {
    if (props.onRetry) {
      props.onRetry();
    } else if (props.onRun) {
      void controller.retry();
    }
  };

  const dismissError = () => {
    if (props.onDismissError) {
      props.onDismissError();
    } else {
      controller.dismissError();
    }
  };

  const showProgressRow = () => progressValue() !== null || Boolean(messageText());

  const progressPercent = () => {
    const p = progressValue();
    return p === null ? null : Math.round(p * 100);
  };

  const progressScale = () => Math.max(0, Math.min(1, progressValue() ?? 0));

  const progressTransition = (): ViewStyle =>
    theme().reducedMotion || theme().terminal
      ? {}
      : {
          transition: `transform ${theme().motion.slide}ms ${theme().motion.ease}`,
        };

  return (
    <TaskPatternScope
      pattern="AsyncActionPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View testID={props.testID} style={[{ gap: 10 }, props.style]}>
        <View style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8 }}>
          <If when={Boolean(props.secondaryActions && props.secondaryActions.length > 0)}>
            <PatternActionBar
              pattern="AsyncActionPattern"
              surface={surface()}
              align="start"
              actions={[
                ...(props.secondaryActions ?? []),
                {
                  id: 'async-primary',
                  label: props.label,
                  emphasis: props.emphasis ?? 'primary',
                  tone: props.tone ?? 'neutral',
                  size: props.size ?? 'md',
                  icon: props.icon,
                  disabled: props.disabled,
                  loading: isLoading(),
                  testID: props.buttonTestID,
                  onPress: triggerRun,
                },
              ]}
            />
          </If>
          <If when={!props.secondaryActions || props.secondaryActions.length === 0}>
            <Button
              testID={props.buttonTestID}
              label={props.label}
              emphasis={props.emphasis ?? 'primary'}
              tone={props.tone ?? 'neutral'}
              size={props.size ?? 'md'}
              surface={toControlSurface(surface())}
              icon={props.icon}
              disabled={props.disabled}
              loading={isLoading()}
              onPress={triggerRun}
            />
          </If>
        </View>

        <If when={showProgressRow()}>
          <View role="status" style={{ gap: 6 }}>
            <If when={Boolean(messageText()) || progressPercent() !== null}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                }}
              >
                <Text
                  style={{
                    flex: 1,
                    minWidth: 0,
                    fontSize: smallSize(),
                    lineHeight: proportionalLineHeight(smallSize(), theme().terminal),
                    color: progressRecipe().statusColor,
                    numberOfLines: 1,
                  }}
                >
                  {messageText() ??
                    (effectiveStatus() === 'running' ? (props.workingMessage ?? 'Working…') : '')}
                </Text>
                <If when={progressPercent() !== null}>
                  <Text
                    style={{
                      fontSize: smallSize(),
                      lineHeight: proportionalLineHeight(smallSize(), theme().terminal),
                      fontWeight: FONT_WEIGHTS.medium,
                      fontVariant: ['tabular-nums'],
                      color: progressRecipe().percentColor,
                    }}
                  >
                    {`${progressPercent()}%`}
                  </Text>
                </If>
              </View>
            </If>
            <If when={progressValue() !== null}>
              <View
                role="progressbar"
                accessibilityLabel={messageText() ?? props.label}
                style={{
                  height: progressRecipe().trackHeight,
                  borderRadius: progressRecipe().trackRadius,
                  backgroundColor: progressRecipe().trackColor,
                  overflow: 'hidden',
                }}
              >
                <View
                  style={{
                    height: '100%',
                    width: '100%',
                    transformOrigin: shared.isRtl() ? '100% 50%' : '0% 50%',
                    transform: [{ scaleX: progressScale() }],
                    borderRadius: progressRecipe().trackRadius,
                    backgroundColor: progressRecipe().fillColor,
                    ...progressTransition(),
                  }}
                />
              </View>
            </If>
          </View>
        </If>

        <If when={Boolean(errorText())}>
          <Callout
            testID={props.testID ? `${props.testID}-error` : undefined}
            tone="danger"
            surface={toFeedbackSurface(surface())}
            title={props.errorTitle ?? 'Action failed'}
            message={errorText()!}
            action={{
              label: props.retryLabel ?? 'Retry',
              emphasis: 'default',
              tone: 'danger',
              loading: isLoading(),
              onPress: triggerRetry,
            }}
            onDismiss={dismissError}
          />
        </If>
      </View>
    </TaskPatternScope>
  );
}
