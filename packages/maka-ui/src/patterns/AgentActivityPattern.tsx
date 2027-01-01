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

import { Text, View, type JSX, type ViewStyle } from 'nsh';
import { FONT_WEIGHTS, proportionalLineHeight } from '../tokens/index.ts';
import { UiIcon, useResolvedTheme } from '../runtime/context.tsx';
import { StatusDot } from '../components/Indicators.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  resolveAgentActivityMeta,
  type AgentActivityStatus,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import { resolveAgentActivityRecipe, type PatternSurface } from './recipes.ts';

export type AgentActivityPatternProps = {
  readonly status: AgentActivityStatus;
  readonly title: string;
  readonly detail?: string;
  /** Optional custom status label overriding the canonical default ("Running", "Failed", etc.). */
  readonly statusLabel?: string;
  /** Hide the inline status text pill when compact single-line presentation is preferred. */
  readonly showStatusLabel?: boolean;
  /** Optional host icon name (resolved via `UiContext.ui.icon`) shown alongside the 6 pt StatusDot. */
  readonly icon?: string;
  /** Optional elapsed duration or timestamp rendered with `tabular-nums`. */
  readonly meta?: string;
  readonly surface?: PatternSurface;
  /** Optional action buttons (Single Primary CTA enforced). */
  readonly actions?: readonly TaskAction[];
  readonly compact?: boolean;
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly dotTestID?: string;
  readonly style?: ViewStyle;
  readonly children?: JSX.Element;
};

/**
 * Layer 4 Agent Activity & Tool Execution Task Pattern using the canonical `6 pt` `StatusDot`,
 * unified `queued | running | needsDecision | failed | completed` visual semantics, contrast-solved
 * surface foregrounds, and Single Primary CTA action bar.
 */
export function AgentActivityPattern(props: AgentActivityPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'sheet';
  const meta = () => resolveAgentActivityMeta(props.status);
  const recipe = () =>
    resolveAgentActivityRecipe(theme(), {
      status: props.status,
      surface: surface(),
    });
  const titleSize = () => theme().typography.fontSizes.secondary;
  const detailSize = () => theme().typography.fontSizes.small;
  const labelText = () => props.statusLabel ?? meta().defaultStatusLabel;
  const showLabel = () => props.showStatusLabel !== false;
  const compact = () => Boolean(props.compact);

  return (
    <TaskPatternScope
      pattern="AgentActivityPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View
        testID={props.testID}
        role={recipe().role}
        accessibilityLabel={`${props.title}: ${labelText()}`}
        style={[
          {
            backgroundColor: recipe().backgroundColor,
            borderWidth: recipe().borderWidth,
            borderColor: recipe().borderColor,
            borderRadius: recipe().borderRadius,
            paddingHorizontal: compact() ? 10 : theme().terminal ? 8 : 12,
            paddingVertical: compact() ? 8 : theme().terminal ? 6 : 10,
            gap: 8,
          },
          props.style,
        ]}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              flexShrink: 0,
            }}
          >
            <View
              style={
                recipe().pulse
                  ? {
                      animationName: 'pulse',
                      animationDuration: theme().motion.pulse,
                      animationTimingFunction: 'ease-in-out',
                      animationIterationCount: 'infinite',
                      animationFrameRate: 24,
                    }
                  : undefined
              }
            >
              <StatusDot
                testID={props.dotTestID ?? (props.testID ? `${props.testID}-dot` : undefined)}
                tone={recipe().dotTone}
                surface={surface()}
                color={recipe().dotColor}
                ring={recipe().dotRing}
                accessibilityLabel={labelText()}
              />
            </View>
            <If when={Boolean(props.icon)}>
              <UiIcon name={props.icon!} size={14} color={() => recipe().iconColor} />
            </If>
          </View>

          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Text
                style={{
                  flex: 1,
                  minWidth: 0,
                  fontSize: titleSize(),
                  lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: recipe().titleColor,
                  numberOfLines: 1,
                }}
              >
                {props.title}
              </Text>
              <If when={showLabel()}>
                <Text
                  testID={props.testID ? `${props.testID}-status` : undefined}
                  style={{
                    fontSize: detailSize(),
                    lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: recipe().statusLabelColor,
                    flexShrink: 0,
                  }}
                >
                  {labelText()}
                </Text>
              </If>
              <If when={Boolean(props.meta)}>
                <Text
                  style={{
                    fontSize: detailSize(),
                    lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
                    fontVariant: ['tabular-nums'],
                    color: recipe().detailColor,
                    flexShrink: 0,
                  }}
                >
                  {props.meta}
                </Text>
              </If>
            </View>
            <If when={Boolean(props.detail)}>
              <Text
                style={{
                  fontSize: detailSize(),
                  lineHeight: proportionalLineHeight(detailSize(), theme().terminal),
                  color: recipe().detailColor,
                  numberOfLines: compact() ? 1 : 2,
                }}
              >
                {props.detail}
              </Text>
            </If>
          </View>

          <If when={compact() && Boolean(props.actions && props.actions.length > 0)}>
            <PatternActionBar
              pattern="AgentActivityPattern"
              surface={surface()}
              backdrop={recipe().backgroundColor}
              align="end"
              actions={props.actions ?? []}
              testID={props.testID ? `${props.testID}-actions` : undefined}
            />
          </If>
        </View>

        <If when={props.children !== undefined}>{props.children}</If>

        <If when={!compact() && Boolean(props.actions && props.actions.length > 0)}>
          <PatternActionBar
            pattern="AgentActivityPattern"
            surface={surface()}
            backdrop={recipe().backgroundColor}
            align="end"
            actions={props.actions ?? []}
            testID={props.testID ? `${props.testID}-actions` : undefined}
          />
        </If>
      </View>
    </TaskPatternScope>
  );
}
