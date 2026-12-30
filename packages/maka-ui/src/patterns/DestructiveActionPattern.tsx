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

import { cleanup, effect, signal, Text, View, type JSX, type ViewRef, type ViewStyle } from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { UiIcon, useResolvedTheme } from '../runtime/context.tsx';
import { Button, IconButton } from '../components/Button.tsx';
import { Callout } from '../components/Feedback.tsx';
import { ModalDialog } from '../components/ModalDialog.tsx';
import { TaskPatternScope, useTaskPatternPolicy } from './actionScope.tsx';
import {
  createDestructiveActionController,
  isConcreteDestructiveVerb,
  type DestructivePath,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
} from './logic.ts';
import {
  resolveUndoBarRecipe,
  toControlSurface,
  toFeedbackSurface,
  type PatternSurface,
} from './recipes.ts';
import type { ButtonEmphasis, ButtonSize } from '../components/recipes.ts';

export type DestructiveActionPatternProps = {
  /**
   * Dual-path destructive model:
   * - `'undo'`: reversible operation executes immediately and surfaces an Undo recovery bar.
   * - `'confirm'`: irreversible operation opens a confirmation `ModalDialog` with initial focus
   *   locked on `Cancel` and a bottom-right concrete-verb CTA (`tone="danger"`).
   */
  readonly path: DestructivePath;
  /** Trigger button label (use a concrete verb, e.g. "Delete project" or "Archive thread"). */
  readonly triggerLabel: string;
  readonly triggerEmphasis?: ButtonEmphasis;
  readonly triggerSize?: ButtonSize;
  readonly triggerIcon?: string;
  readonly disabled?: boolean;
  readonly surface?: PatternSurface;
  /** Executes the destructive action (immediately for `'undo'`, after confirm for `'confirm'`). */
  readonly onExecute: () => void | Promise<void>;

  /** Reversible (`path="undo"`) options. */
  readonly onUndo?: () => void | Promise<void>;
  readonly onCommit?: () => void;
  readonly undoMessage?: string;
  readonly undoDetail?: string;
  readonly undoLabel?: string;
  readonly undoDurationMs?: number;

  /** Irreversible (`path="confirm"`) options. */
  readonly confirmTitle?: string;
  readonly confirmDescription?: string;
  /** Concrete bottom-right destructive CTA verb (e.g. "Delete permanently", "Clear history"). */
  readonly confirmLabel?: string;
  readonly cancelLabel?: string;
  readonly confirmContent?: JSX.Element;

  /** Optional controlled state overrides for fixtures/screenshots. */
  readonly confirmOpen?: boolean;
  readonly undoOpen?: boolean;
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  /** Invoked when a `path="confirm"` CTA uses a vague label like "OK", "Yes", or "Confirm". */
  readonly onVagueConfirmLabel?: (label: string) => void;
  readonly testID?: string;
  readonly triggerTestID?: string;
  readonly dialogTestID?: string;
  readonly undoBarTestID?: string;
  readonly style?: ViewStyle;
};

/**
 * Layer 4 Destructive Action Task Pattern enforcing the dual-path safety model:
 * reversible actions use an immediate Undo recovery bar, while irreversible actions require a
 * confirmation `ModalDialog` with initial keyboard focus locked on `Cancel` and a bottom-right
 * concrete-verb `tone="danger"` CTA.
 */
export function DestructiveActionPattern(props: DestructiveActionPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const undoRecipe = () => resolveUndoBarRecipe(theme(), surface());
  const bodySize = () => theme().typography.fontSizes.secondary;
  const smallSize = () => theme().typography.fontSizes.small;

  const snap = signal({
    confirmOpen: false,
    undoOpen: false,
    executing: false,
    undoing: false,
    error: null as string | null,
  });

  const controller = createDestructiveActionController({
    path: props.path,
    onExecute: () => props.onExecute(),
    onUndo: props.onUndo ? () => props.onUndo!() : undefined,
    onCommit: props.onCommit,
    undoDurationMs: props.undoDurationMs ?? 6000,
    onChange: (next) => {
      snap.set({
        confirmOpen: next.confirmOpen,
        undoOpen: next.undoOpen,
        executing: next.executing,
        undoing: next.undoing,
        error: next.error,
      });
    },
  });

  cleanup(() => controller.dispose());

  let cancelButtonRef: ViewRef | null = null;

  const isConfirmOpen = () =>
    props.confirmOpen !== undefined ? props.confirmOpen : snap().confirmOpen;
  const isUndoOpen = () => (props.undoOpen !== undefined ? props.undoOpen : snap().undoOpen);

  const inheritedPolicy = useTaskPatternPolicy();
  const confirmVerb = () => props.confirmLabel ?? props.triggerLabel;
  const warnedVagueLabels = new Set<string>();

  effect(() => {
    if (props.path !== 'confirm') return;
    const verb = confirmVerb();
    if (isConcreteDestructiveVerb(verb)) return;
    const policy = props.primaryCtaPolicy ?? inheritedPolicy.primaryCtaPolicy;
    props.onVagueConfirmLabel?.(verb);
    if (policy === 'throw') {
      throw new Error(
        `DestructiveActionPattern requires a concrete action verb for confirmLabel, got "${verb}".`,
      );
    }
    if (!warnedVagueLabels.has(verb)) {
      warnedVagueLabels.add(verb);
      console.warn(
        `DestructiveActionPattern: confirmLabel "${verb}" is too vague; use a concrete verb such as "Delete workspace".`,
      );
    }
  });

  return (
    <TaskPatternScope
      pattern="DestructiveActionPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View testID={props.testID} style={[{ gap: 10 }, props.style]}>
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          <Button
            testID={props.triggerTestID ?? (props.testID ? `${props.testID}-trigger` : undefined)}
            label={props.triggerLabel}
            emphasis={props.triggerEmphasis ?? 'default'}
            tone="danger"
            size={props.triggerSize ?? 'md'}
            surface={toControlSurface(surface())}
            icon={props.triggerIcon}
            disabled={props.disabled}
            loading={props.path === 'undo' && snap().executing}
            onPress={() => {
              void controller.trigger();
            }}
          />
        </View>

        <If when={props.path === 'undo' && isUndoOpen()}>
          <View
            testID={props.undoBarTestID ?? (props.testID ? `${props.testID}-undo-bar` : undefined)}
            role="status"
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              flexWrap: 'wrap',
              gap: 10,
              paddingHorizontal: theme().terminal ? 8 : 12,
              paddingVertical: theme().terminal ? 6 : 8,
              backgroundColor: undoRecipe().backgroundColor,
              borderWidth: undoRecipe().borderWidth,
              borderColor: undoRecipe().borderColor,
              borderRadius: undoRecipe().borderRadius,
            }}
          >
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 140 }}
            >
              <UiIcon name="warning" size={14} color={() => undoRecipe().iconColor} />
              <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                <Text
                  style={{
                    fontSize: bodySize(),
                    lineHeight: proportionalLineHeight(bodySize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: undoRecipe().messageColor,
                  }}
                >
                  {props.undoMessage ?? `${props.triggerLabel} completed`}
                </Text>
                <If when={Boolean(props.undoDetail)}>
                  <Text
                    style={{
                      fontSize: smallSize(),
                      lineHeight: proportionalLineHeight(smallSize(), theme().terminal),
                      color: undoRecipe().detailColor,
                    }}
                  >
                    {props.undoDetail}
                  </Text>
                </If>
              </View>
            </View>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <If when={props.onUndo !== undefined}>
                <Button
                  testID={props.testID ? `${props.testID}-undo-btn` : undefined}
                  label={props.undoLabel ?? 'Undo'}
                  emphasis="default"
                  tone="neutral"
                  size="sm"
                  surface={toControlSurface(surface())}
                  loading={snap().undoing}
                  onPress={() => {
                    void controller.undo();
                  }}
                />
              </If>
              <IconButton
                size="sm"
                emphasis="quiet"
                surface={toControlSurface(surface())}
                icon="close"
                iconSize={12}
                label="Dismiss"
                disabled={snap().undoing}
                onPress={() => controller.dismissUndo()}
              />
            </View>
          </View>
        </If>

        <If when={props.path === 'undo' && Boolean(snap().error)}>
          <Callout
            tone="danger"
            surface={toFeedbackSurface(surface())}
            message={snap().error!}
            onDismiss={() => controller.dismissError()}
          />
        </If>

        <If when={props.path === 'confirm'}>
          <ModalDialog
            open={isConfirmOpen()}
            size="sm"
            role="alertdialog"
            dismissOnBackdrop={false}
            testID={props.dialogTestID ?? (props.testID ? `${props.testID}-dialog` : undefined)}
            title={props.confirmTitle ?? `${confirmVerb()}?`}
            description={props.confirmDescription ?? 'This action cannot be undone.'}
            onOpen={() => {
              cancelButtonRef?.focus();
            }}
            onCancel={() => controller.cancelConfirm()}
            footer={
              <>
                <Button
                  testID={props.testID ? `${props.testID}-cancel` : undefined}
                  label={props.cancelLabel ?? 'Cancel'}
                  emphasis="default"
                  tone="neutral"
                  autoFocus
                  ref={(node) => {
                    cancelButtonRef = node;
                  }}
                  disabled={snap().executing}
                  onPress={() => controller.cancelConfirm()}
                />
                <Button
                  testID={props.testID ? `${props.testID}-confirm` : undefined}
                  label={confirmVerb()}
                  emphasis="primary"
                  tone="danger"
                  loading={snap().executing}
                  onPress={() => {
                    void controller.confirm();
                  }}
                />
              </>
            }
          >
            <View style={{ gap: 10 }}>
              <If when={props.confirmContent !== undefined}>{props.confirmContent}</If>
              <If when={Boolean(snap().error)}>
                <Callout
                  tone="danger"
                  surface="panel"
                  message={snap().error!}
                  onDismiss={() => controller.dismissError()}
                />
              </If>
            </View>
          </ModalDialog>
        </If>
      </View>
    </TaskPatternScope>
  );
}
