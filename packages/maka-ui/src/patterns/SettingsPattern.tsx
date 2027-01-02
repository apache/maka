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

import { Text, View, type JSX, type ViewRef, type ViewStyle } from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { useResolvedTheme } from '../runtime/context.tsx';
import { Button } from '../components/Button.tsx';
import { Callout } from '../components/Feedback.tsx';
import { StatusDot } from '../components/Indicators.tsx';
import { ModalDialog } from '../components/ModalDialog.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  type SettingsMode,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import {
  resolvePatternSurfacePalette,
  resolveSettingsDirtyBarRecipe,
  toFeedbackSurface,
  type PatternSurface,
} from './recipes.ts';

export type SettingsPatternProps = {
  /**
   * - `'instant'`: edits apply immediately with inline error + rollback feedback on failure.
   * - `'draft'`: edits accumulate into a dirty draft with a save/discard bar, unsaved-leave
   *   confirmation modal, and rollback recovery on failure.
   */
  readonly mode: SettingsMode;
  readonly title?: string;
  readonly description?: string;
  readonly surface?: PatternSurface;
  /** Draft mode: whether unsaved edits are present. */
  readonly dirty?: boolean;
  /** Whether an apply/save operation is in flight. */
  readonly saving?: boolean;
  /** Active error message when save/apply fails. */
  readonly error?: string | null;
  /** Optional notice indicating the previous value was restored after failure. */
  readonly rolledBack?: boolean;
  readonly errorTitle?: string;
  readonly rolledBackTitle?: string;
  readonly rolledBackMessage?: string;
  readonly dirtyLabel?: string;
  readonly dirtyDetail?: string;
  readonly saveLabel?: string;
  readonly discardLabel?: string;
  readonly rollbackLabel?: string;
  readonly retryLabel?: string;
  readonly onSave?: () => void;
  readonly onDiscard?: () => void;
  readonly onRollback?: () => void;
  readonly onRetry?: () => void;
  readonly onDismissError?: () => void;
  /** Controls the unsaved-leave confirmation dialog in `mode="draft"`. */
  readonly leavePromptOpen?: boolean;
  readonly leaveTitle?: string;
  readonly leaveDescription?: string;
  readonly leaveStayLabel?: string;
  readonly leaveDiscardLabel?: string;
  readonly leaveSaveLabel?: string;
  readonly onCancelLeave?: () => void;
  readonly onConfirmLeave?: () => void;
  readonly onSaveAndLeave?: () => void;
  /** Optional header actions (subject to container Single Primary CTA invariant). */
  readonly headerActions?: readonly TaskAction[];
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly dirtyBarTestID?: string;
  readonly leaveDialogTestID?: string;
  readonly style?: ViewStyle;
  readonly children: JSX.Element;
};

/**
 * Layer 4 Settings Task Pattern supporting both instant-apply (with failure rollback callout)
 * and draft-edit workflows (dirty save bar, unsaved-leave confirmation dialog, and failure rollback).
 */
export function SettingsPattern(props: SettingsPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const palette = () => resolvePatternSurfacePalette(theme(), surface());
  const dirtyBar = () => resolveSettingsDirtyBarRecipe(theme(), surface());
  const titleSize = () => theme().typography.fontSizes.section;
  const descSize = () => theme().typography.fontSizes.secondary;
  const bodySize = () => theme().typography.fontSizes.secondary;
  const smallSize = () => theme().typography.fontSizes.small;
  let stayButtonRef: ViewRef | null = null;

  const showDirtyBar = () =>
    props.mode === 'draft' && (Boolean(props.dirty) || Boolean(props.saving));

  const dirtyActions = (): readonly TaskAction[] => {
    const actions: TaskAction[] = [];
    if (props.onDiscard) {
      actions.push({
        id: 'discard',
        label: props.discardLabel ?? 'Discard',
        emphasis: 'quiet',
        tone: 'neutral',
        disabled: Boolean(props.saving),
        testID: props.dirtyBarTestID ? `${props.dirtyBarTestID}-discard` : undefined,
        onPress: props.onDiscard,
      });
    }
    if (props.onSave) {
      actions.push({
        id: 'save',
        label: props.saveLabel ?? 'Save changes',
        emphasis: 'primary',
        tone: 'neutral',
        loading: Boolean(props.saving),
        disabled: !props.dirty && !props.saving,
        testID: props.dirtyBarTestID ? `${props.dirtyBarTestID}-save` : undefined,
        onPress: props.onSave,
      });
    }
    return actions;
  };

  return (
    <TaskPatternScope
      pattern="SettingsPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View testID={props.testID} style={[{ gap: 16 }, props.style]}>
        <If
          when={Boolean(
            props.title ||
              props.description ||
              (props.headerActions && props.headerActions.length > 0),
          )}
        >
          <View style={{ gap: 4 }}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 12 }}>
              <If when={Boolean(props.title)}>
                <Text
                  role="header"
                  style={{
                    flex: 1,
                    minWidth: 0,
                    fontSize: titleSize(),
                    lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: palette().textColor,
                  }}
                >
                  {props.title}
                </Text>
              </If>
              <If when={Boolean(props.headerActions && props.headerActions.length > 0)}>
                <PatternActionBar
                  pattern="SettingsPattern"
                  surface={surface()}
                  actions={props.headerActions ?? []}
                />
              </If>
            </View>
            <If when={Boolean(props.description)}>
              <Text
                style={{
                  fontSize: descSize(),
                  lineHeight: proportionalLineHeight(descSize(), theme().terminal),
                  color: palette().mutedColor,
                }}
              >
                {props.description}
              </Text>
            </If>
          </View>
        </If>

        <If when={Boolean(props.error) && !props.leavePromptOpen}>
          <Callout
            tone="danger"
            surface={toFeedbackSurface(surface())}
            title={
              props.rolledBack
                ? (props.rolledBackTitle ?? 'Previous setting restored')
                : (props.errorTitle ?? 'Could not save setting')
            }
            message={props.error!}
            detail={props.rolledBack ? props.rolledBackMessage : undefined}
            action={
              props.onRetry
                ? {
                    label: props.retryLabel ?? 'Retry',
                    emphasis: 'default',
                    tone: 'danger',
                    loading: Boolean(props.saving),
                    onPress: props.onRetry,
                  }
                : undefined
            }
            secondaryAction={
              props.onRollback && !props.rolledBack
                ? {
                    label: props.rollbackLabel ?? 'Revert changes',
                    emphasis: 'quiet',
                    tone: 'neutral',
                    onPress: props.onRollback,
                  }
                : undefined
            }
            onDismiss={props.onDismissError}
          />
        </If>

        <View style={{ gap: 12 }}>{props.children}</View>

        <If when={showDirtyBar()}>
          <View
            testID={props.dirtyBarTestID}
            role="status"
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              flexWrap: 'wrap',
              gap: 12,
              paddingHorizontal: theme().terminal ? 8 : 12,
              paddingVertical: theme().terminal ? 6 : 10,
              backgroundColor: dirtyBar().backgroundColor,
              borderWidth: dirtyBar().borderWidth,
              borderColor: dirtyBar().borderColor,
              borderRadius: dirtyBar().borderRadius,
              ...(dirtyBar().boxShadow ? { boxShadow: dirtyBar().boxShadow } : {}),
            }}
          >
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 160 }}
            >
              <StatusDot tone="warning" surface={surface()} color={dirtyBar().dotColor} />
              <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                <Text
                  style={{
                    fontSize: bodySize(),
                    lineHeight: proportionalLineHeight(bodySize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: dirtyBar().titleColor,
                  }}
                >
                  {props.dirtyLabel ?? 'You have unsaved changes'}
                </Text>
                <If when={Boolean(props.dirtyDetail)}>
                  <Text
                    style={{
                      fontSize: smallSize(),
                      lineHeight: proportionalLineHeight(smallSize(), theme().terminal),
                      color: dirtyBar().detailColor,
                    }}
                  >
                    {props.dirtyDetail}
                  </Text>
                </If>
              </View>
            </View>
            <PatternActionBar
              pattern="SettingsPattern"
              surface={surface()}
              actions={dirtyActions()}
            />
          </View>
        </If>

        <ModalDialog
          open={Boolean(props.leavePromptOpen)}
          size={props.onSaveAndLeave ? 'md' : 'sm'}
          role="alertdialog"
          dismissOnBackdrop={false}
          testID={props.leaveDialogTestID}
          title={props.leaveTitle ?? 'Unsaved changes'}
          description={
            props.leaveDescription ?? 'Leave without saving? Your draft changes will be discarded.'
          }
          onOpen={() => stayButtonRef?.focus()}
          onCancel={() => {
            if (!props.saving) props.onCancelLeave?.();
          }}
          footer={
            <>
              <Button
                label={props.leaveStayLabel ?? 'Keep editing'}
                emphasis="default"
                tone="neutral"
                autoFocus
                ref={(node) => {
                  stayButtonRef = node;
                }}
                disabled={Boolean(props.saving)}
                testID={props.leaveDialogTestID ? `${props.leaveDialogTestID}-stay` : undefined}
                onPress={() => props.onCancelLeave?.()}
              />
              <If when={props.onConfirmLeave !== undefined}>
                <Button
                  label={props.leaveDiscardLabel ?? 'Discard changes'}
                  emphasis={props.onSaveAndLeave ? 'subtle' : 'primary'}
                  tone="danger"
                  disabled={Boolean(props.saving)}
                  testID={
                    props.leaveDialogTestID ? `${props.leaveDialogTestID}-discard` : undefined
                  }
                  onPress={() => props.onConfirmLeave?.()}
                />
              </If>
              <If when={props.onSaveAndLeave !== undefined}>
                <Button
                  label={props.leaveSaveLabel ?? 'Save and leave'}
                  emphasis="primary"
                  tone="neutral"
                  loading={Boolean(props.saving)}
                  testID={props.leaveDialogTestID ? `${props.leaveDialogTestID}-save` : undefined}
                  onPress={() => props.onSaveAndLeave?.()}
                />
              </If>
            </>
          }
        >
          <View style={{ gap: 10 }}>
            <If when={Boolean(props.error)}>
              <Callout
                testID={props.leaveDialogTestID ? `${props.leaveDialogTestID}-error` : undefined}
                tone="danger"
                surface="panel"
                title={
                  props.rolledBack
                    ? (props.rolledBackTitle ?? 'Previous setting restored')
                    : (props.errorTitle ?? 'Could not save setting')
                }
                message={props.error!}
                detail={props.rolledBack ? props.rolledBackMessage : undefined}
                onDismiss={props.onDismissError}
              />
            </If>
          </View>
        </ModalDialog>
      </View>
    </TaskPatternScope>
  );
}
