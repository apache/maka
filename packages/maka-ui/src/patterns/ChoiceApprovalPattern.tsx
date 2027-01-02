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
  effect,
  Text,
  View,
  type JSX,
  type KeyEvent,
  type ViewRef,
  type ViewStyle,
} from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { UiIcon, useResolvedTheme } from '../runtime/context.tsx';
import { Button } from '../components/Button.tsx';
import { Callout } from '../components/Feedback.tsx';
import { Pill } from '../components/Indicators.tsx';
import { Surface } from '../components/Surface.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  resolveNextChoiceIndex,
  toggleChoiceSelection,
  type ChoiceOptionItem,
  type ChoiceSelectionMode,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import {
  resolveChoiceContainerSurface,
  resolveChoiceOptionRecipe,
  resolvePatternSurfacePalette,
  toControlSurface,
  toFeedbackSurface,
  type PatternSurface,
} from './recipes.ts';

export type ChoiceApprovalPatternProps = {
  readonly title: string;
  readonly description?: string;
  readonly badge?: string;
  readonly surface?: PatternSurface;
  readonly selectionMode?: ChoiceSelectionMode;
  readonly options?: readonly ChoiceOptionItem[];
  readonly selectedIds?: readonly string[];
  readonly onChangeSelection?: (nextSelectedIds: readonly string[]) => void;
  /** Optional custom context body rendered above the options/actions (e.g. approval diff summary). */
  readonly context?: JSX.Element;
  readonly error?: string | null;
  readonly primaryAction?: TaskAction;
  readonly secondaryActions?: readonly TaskAction[];
  /** Alternative flat action list (enforced against Single Primary CTA). */
  readonly actions?: readonly TaskAction[];
  /** Require at least one selected option before enabling `primaryAction` when options exist. */
  readonly requireSelection?: boolean;
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly style?: ViewStyle;
};

/**
 * Layer 4 Choice & Approval Task Pattern providing structured single/multiple selection,
 * keyboard arrow/Home/End navigation across enabled choices, and a deterministic Single Primary
 * CTA action bar.
 */
export function ChoiceApprovalPattern(props: ChoiceApprovalPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const containerSurface = () => resolveChoiceContainerSurface(surface());
  const mode = () => props.selectionMode ?? 'single';
  const palette = () => resolvePatternSurfacePalette(theme(), containerSurface());
  const titleSize = () => theme().typography.fontSizes.title;
  const descSize = () => theme().typography.fontSizes.secondary;
  const optionTitleSize = () => theme().typography.fontSizes.secondary;
  const optionDescSize = () => theme().typography.fontSizes.small;

  const optionRefs = new Map<string, ViewRef>();

  effect(() => {
    const activeIds = new Set((props.options ?? []).map((opt) => opt.id));
    for (const id of optionRefs.keys()) {
      if (!activeIds.has(id)) {
        optionRefs.delete(id);
      }
    }
  });

  cleanup(() => {
    optionRefs.clear();
  });

  const selectedSet = () => new Set(props.selectedIds ?? []);

  const activateOption = (option: ChoiceOptionItem) => {
    if (option.disabled) return;
    const next = toggleChoiceSelection(props.selectedIds ?? [], option.id, mode());
    props.onChangeSelection?.(next);
  };

  const handleOptionKeyDown = (index: number, event: KeyEvent) => {
    const options = props.options ?? [];
    if (options.length === 0) return;
    const nextIndex = resolveNextChoiceIndex(options, index, event.key);
    if (nextIndex >= 0 && nextIndex !== index) {
      const target = options[nextIndex];
      if (target) {
        optionRefs.get(target.id)?.focus();
        if (mode() === 'single') {
          activateOption(target);
        }
      }
    }
  };

  const resolvedActions = (): readonly TaskAction[] => {
    if (props.actions) return props.actions;
    const list: TaskAction[] = [];
    if (props.secondaryActions) {
      list.push(...props.secondaryActions);
    }
    if (props.primaryAction) {
      const needsChoice =
        Boolean(props.requireSelection) &&
        (props.options?.length ?? 0) > 0 &&
        (props.selectedIds?.length ?? 0) === 0;
      list.push({
        ...props.primaryAction,
        emphasis: props.primaryAction.emphasis ?? 'primary',
        disabled: Boolean(props.primaryAction.disabled) || needsChoice,
      });
    }
    return list;
  };

  return (
    <TaskPatternScope
      pattern="ChoiceApprovalPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <Surface
        level={containerSurface()}
        bordered={containerSurface() !== 'canvas'}
        testID={props.testID}
        style={{
          padding: theme().terminal ? 10 : 12,
          gap: 12,
          ...(containerSurface() === 'canvas'
            ? {
                backgroundColor: palette().backgroundColor,
                borderWidth: palette().borderWidth,
                borderColor: palette().borderColor,
              }
            : {}),
          ...props.style,
        }}
      >
        <View style={{ gap: 4 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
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
            <If when={Boolean(props.badge)}>
              <Pill label={props.badge!} size="sm" tone="accent" surface={containerSurface()} />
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

        <If when={props.context !== undefined}>{props.context}</If>

        <If when={Boolean(props.options && props.options.length > 0)}>
          <View
            role={mode() === 'single' ? 'radiogroup' : 'group'}
            accessibilityLabel={props.title}
            style={{ gap: 8 }}
          >
            <Each of={props.options ?? []} key={(opt) => opt.id}>
              {(opt, index) => {
                const isSelected = () => selectedSet().has(opt().id);
                const isSingle = () => mode() === 'single';
                const optRecipe = () =>
                  resolveChoiceOptionRecipe(theme(), {
                    surface: containerSurface(),
                    selected: isSelected(),
                    disabled: opt().disabled,
                    selectionMode: isSingle() ? 'single' : 'multiple',
                  });
                return (
                  <View onKeyDown={(event) => handleOptionKeyDown(index(), event)}>
                    <Button
                      emphasis="bare"
                      fullWidth
                      surface={toControlSurface(containerSurface())}
                      disabled={opt().disabled}
                      selected={isSelected()}
                      role={isSingle() ? 'radio' : 'checkbox'}
                      accessibilityLabel={opt().label}
                      accessibilityState={{
                        checked: isSelected(),
                        selected: isSelected(),
                        disabled: Boolean(opt().disabled),
                      }}
                      testID={props.testID ? `${props.testID}-option-${opt().id}` : undefined}
                      ref={(node) => {
                        optionRefs.set(opt().id, node);
                      }}
                      onPress={() => activateOption(opt())}
                      style={{
                        paddingHorizontal: theme().terminal ? 8 : 12,
                        paddingVertical: theme().terminal ? 6 : 10,
                        backgroundColor: optRecipe().backgroundColor,
                        borderWidth: optRecipe().borderWidth,
                        borderColor: optRecipe().borderColor,
                        borderRadius: optRecipe().borderRadius,
                      }}
                      hoverStyle={{ backgroundColor: optRecipe().hoverBackgroundColor }}
                      activeStyle={{ backgroundColor: optRecipe().pressBackgroundColor }}
                    >
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'flex-start',
                          gap: 10,
                          flex: 1,
                          minWidth: 0,
                        }}
                      >
                        <View
                          accessibilityElementsHidden
                          style={{
                            width: 16,
                            height: 16,
                            marginTop: 2,
                            flexShrink: 0,
                            borderRadius: optRecipe().indicatorRadius,
                            borderWidth: 1.5,
                            borderColor: optRecipe().indicatorBorderColor,
                            backgroundColor: optRecipe().indicatorBackgroundColor,
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <If when={isSelected()}>
                            <If
                              when={isSingle()}
                              else={
                                <UiIcon
                                  name="check"
                                  size={10}
                                  color={() => optRecipe().indicatorMarkColor}
                                />
                              }
                            >
                              <View
                                style={{
                                  width: 6,
                                  height: 6,
                                  borderRadius: optRecipe().indicatorDotRadius,
                                  backgroundColor: optRecipe().indicatorMarkColor,
                                }}
                              />
                            </If>
                          </If>
                        </View>
                        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <If when={Boolean(opt().icon)}>
                              <UiIcon
                                name={opt().icon!}
                                size={14}
                                color={() => optRecipe().titleColor}
                              />
                            </If>
                            <Text
                              style={{
                                flex: 1,
                                minWidth: 0,
                                fontSize: optionTitleSize(),
                                lineHeight: proportionalLineHeight(
                                  optionTitleSize(),
                                  theme().terminal,
                                ),
                                fontWeight: FONT_WEIGHTS.medium,
                                color: optRecipe().titleColor,
                              }}
                            >
                              {opt().label}
                            </Text>
                            <If when={Boolean(opt().badge)}>
                              <Pill
                                label={opt().badge!}
                                size="sm"
                                tone="neutral"
                                surface={containerSurface()}
                              />
                            </If>
                          </View>
                          <If when={Boolean(opt().description)}>
                            <Text
                              style={{
                                fontSize: optionDescSize(),
                                lineHeight: proportionalLineHeight(
                                  optionDescSize(),
                                  theme().terminal,
                                ),
                                color: optRecipe().descriptionColor,
                              }}
                            >
                              {opt().description}
                            </Text>
                          </If>
                          <If when={Boolean(opt().detail)}>
                            <Text
                              style={{
                                fontSize: optionDescSize(),
                                lineHeight: proportionalLineHeight(
                                  optionDescSize(),
                                  theme().terminal,
                                ),
                                color: optRecipe().descriptionColor,
                              }}
                            >
                              {opt().detail}
                            </Text>
                          </If>
                        </View>
                      </View>
                    </Button>
                  </View>
                );
              }}
            </Each>
          </View>
        </If>

        <If when={Boolean(props.error)}>
          <Callout tone="danger" surface={toFeedbackSurface(surface())} message={props.error!} />
        </If>

        <PatternActionBar
          pattern="ChoiceApprovalPattern"
          surface={containerSurface()}
          align="end"
          actions={resolvedActions()}
          testID={props.testID ? `${props.testID}-actions` : undefined}
        />
      </Surface>
    </TaskPatternScope>
  );
}
