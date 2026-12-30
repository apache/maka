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
import { Callout, EmptyState } from '../components/Feedback.tsx';
import { Pill } from '../components/Indicators.tsx';
import { Surface } from '../components/Surface.tsx';
import { TextField } from '../components/TextField.tsx';
import { PatternActionBar, TaskPatternScope } from './actionScope.tsx';
import {
  buildCollectionSkeletonSpecs,
  formatCollectionCount,
  resolveCollectionState,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import { resolveCollectionRecipe, toFeedbackSurface, type PatternSurface } from './recipes.ts';

export type CollectionFilterOption = {
  readonly id: string;
  readonly label: string;
  readonly count?: number;
};

export type CollectionPatternProps = {
  readonly title?: string;
  readonly surface?: PatternSurface;
  readonly totalCount: number;
  readonly filteredCount?: number;
  readonly loading?: boolean;
  readonly skeletonCount?: number;
  readonly error?: string | null;
  readonly onRetry?: () => void;

  /** Optional built-in search input. */
  readonly searchQuery?: string;
  readonly searchPlaceholder?: string;
  readonly onSearchChange?: (query: string) => void;

  /** Optional filter chips bar. */
  readonly filters?: readonly CollectionFilterOption[];
  readonly activeFilterId?: string;
  readonly onFilterChange?: (filterId: string) => void;
  readonly hasActiveFilter?: boolean;
  readonly onClearFilters?: () => void;

  /** Empty / filtered-empty copy and actions. */
  readonly loadingLabel?: string;
  readonly errorTitle?: string;
  readonly refreshErrorTitle?: string;
  readonly retryLabel?: string;
  readonly clearFiltersLabel?: string;
  readonly emptyTitle?: string;
  readonly emptyDescription?: string;
  readonly emptyIcon?: string;
  readonly emptyAction?: TaskAction;
  readonly filteredEmptyTitle?: string;
  readonly filteredEmptyDescription?: string;

  /** Optional header actions (Single Primary CTA enforced). */
  readonly headerActions?: readonly TaskAction[];
  readonly compact?: boolean;
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly style?: ViewStyle;
  readonly children: JSX.Element;
};

/**
 * Layer 4 Collection Task Pattern combining header counts (`tabular-nums`), search/filter pills,
 * deterministic loading skeletons, `EmptyState` (empty / filtered-empty / error), and list body.
 */
export function CollectionPattern(props: CollectionPatternProps): JSX.Element {
  const theme = () => useResolvedTheme();
  const surface = () => props.surface ?? 'panel';
  const recipe = () => resolveCollectionRecipe(theme(), surface());
  const titleSize = () => theme().typography.fontSizes.subtitle;
  const countSize = () => theme().typography.fontSizes.small;

  const effectiveFilteredCount = () => props.filteredCount ?? props.totalCount;
  const hasFilter = () =>
    props.hasActiveFilter !== undefined
      ? props.hasActiveFilter
      : Boolean(props.searchQuery?.trim()) ||
        Boolean(props.activeFilterId && props.activeFilterId !== 'all');

  const viewState = () =>
    resolveCollectionState({
      loading: props.loading,
      error: props.error,
      totalCount: props.totalCount,
      filteredCount: effectiveFilteredCount(),
      hasActiveFilter: hasFilter(),
    });

  const countLabel = () => formatCollectionCount(effectiveFilteredCount(), props.totalCount);
  const skeletonRows = () => buildCollectionSkeletonSpecs(props.skeletonCount ?? 4);

  return (
    <TaskPatternScope
      pattern="CollectionPattern"
      primaryCtaPolicy={props.primaryCtaPolicy}
      onPrimaryCtaViolation={props.onPrimaryCtaViolation}
    >
      <View testID={props.testID} style={[{ gap: 12, minHeight: 0 }, props.style]}>
        <If
          when={Boolean(
            props.title ||
              (props.headerActions && props.headerActions.length > 0) ||
              props.totalCount >= 0,
          )}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}>
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0 }}
            >
              <If when={Boolean(props.title)}>
                <Text
                  role="header"
                  style={{
                    fontSize: titleSize(),
                    lineHeight: proportionalLineHeight(titleSize(), theme().terminal),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: recipe().titleColor,
                    flexShrink: 1,
                    minWidth: 0,
                    numberOfLines: 1,
                  }}
                >
                  {props.title}
                </Text>
              </If>
              <Text
                testID={props.testID ? `${props.testID}-count` : undefined}
                style={{
                  fontSize: countSize(),
                  lineHeight: proportionalLineHeight(countSize(), theme().terminal),
                  fontWeight: FONT_WEIGHTS.medium,
                  fontVariant: ['tabular-nums'],
                  color: recipe().countColor,
                }}
              >
                {countLabel()}
              </Text>
            </View>
            <If when={Boolean(props.headerActions && props.headerActions.length > 0)}>
              <PatternActionBar
                pattern="CollectionPattern"
                surface={surface()}
                actions={props.headerActions ?? []}
              />
            </If>
          </View>
        </If>

        <If when={Boolean(props.onSearchChange || (props.filters && props.filters.length > 0))}>
          <View style={{ gap: 8 }}>
            <If when={props.onSearchChange !== undefined}>
              <TextField
                testID={props.testID ? `${props.testID}-search` : undefined}
                value={props.searchQuery ?? ''}
                placeholder={props.searchPlaceholder ?? 'Filter items…'}
                leading={<UiIcon name="search" size={14} color={() => recipe().countColor} />}
                clearable
                onChange={(value) => props.onSearchChange?.(value)}
              />
            </If>
            <If when={Boolean(props.filters && props.filters.length > 0)}>
              <View
                style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 6 }}
              >
                <Each of={props.filters ?? []} key={(filter) => filter.id}>
                  {(filter) => {
                    const selected = () => props.activeFilterId === filter().id;
                    const label = () =>
                      filter().count !== undefined
                        ? `${filter().label} (${filter().count})`
                        : filter().label;
                    return (
                      <Pill
                        testID={props.testID ? `${props.testID}-filter-${filter().id}` : undefined}
                        label={label()}
                        size="sm"
                        surface={surface()}
                        tone={selected() ? 'accent' : 'neutral'}
                        selected={selected()}
                        onPress={() => props.onFilterChange?.(filter().id)}
                      />
                    );
                  }}
                </Each>
              </View>
            </If>
          </View>
        </If>

        <If when={viewState() === 'loading'}>
          <View
            testID={props.testID ? `${props.testID}-skeleton` : undefined}
            role="status"
            accessibilityLabel={props.loadingLabel ?? 'Loading items'}
            style={{ gap: 8 }}
          >
            <Each of={skeletonRows()} key={(row) => String(row.index)}>
              {(row) => (
                <View
                  style={{
                    paddingHorizontal: 12,
                    paddingVertical: 10,
                    gap: 8,
                    backgroundColor: recipe().skeletonRowBackgroundColor,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: recipe().borderColor,
                    borderRadius: recipe().skeletonRowRadius,
                  }}
                >
                  <View
                    style={{
                      height: 12,
                      width: row().titleWidthPercent,
                      borderRadius: recipe().skeletonBarRadius,
                      backgroundColor: recipe().skeletonBarColor,
                    }}
                  />
                  <View
                    style={{
                      height: 10,
                      width: row().subtitleWidthPercent,
                      borderRadius: recipe().skeletonBarRadius,
                      backgroundColor: recipe().skeletonSubtleBarColor,
                    }}
                  />
                </View>
              )}
            </Each>
          </View>
        </If>

        <If when={viewState() === 'error'}>
          <EmptyState
            testID={props.testID ? `${props.testID}-error` : undefined}
            tone="danger"
            compact={props.compact}
            surface={toFeedbackSurface(surface())}
            title={props.errorTitle ?? 'Could not load items'}
            description={props.error ?? undefined}
            actions={
              props.onRetry
                ? [
                    {
                      label: props.retryLabel ?? 'Retry',
                      emphasis: 'default',
                      tone: 'danger',
                      onPress: props.onRetry,
                    },
                  ]
                : undefined
            }
          />
        </If>

        <If when={viewState() === 'empty'}>
          <View style={{ alignItems: 'center', gap: 10 }}>
            <EmptyState
              testID={props.testID ? `${props.testID}-empty` : undefined}
              tone="neutral"
              compact={props.compact}
              surface={toFeedbackSurface(surface())}
              icon={props.emptyIcon}
              title={props.emptyTitle ?? 'No items yet'}
              description={props.emptyDescription}
            />
            <If when={props.emptyAction !== undefined}>
              <PatternActionBar
                pattern="CollectionPattern"
                surface={surface()}
                align="start"
                actions={props.emptyAction ? [props.emptyAction] : []}
                testID={props.testID ? `${props.testID}-empty-actions` : undefined}
              />
            </If>
          </View>
        </If>

        <If when={viewState() === 'filtered-empty'}>
          <EmptyState
            testID={props.testID ? `${props.testID}-filtered-empty` : undefined}
            tone="neutral"
            compact={props.compact}
            surface={toFeedbackSurface(surface())}
            icon="search"
            title={props.filteredEmptyTitle ?? 'No matching items'}
            description={
              props.filteredEmptyDescription ?? 'Try adjusting or clearing your active filters.'
            }
            actions={
              props.onClearFilters
                ? [
                    {
                      label: props.clearFiltersLabel ?? 'Clear filters',
                      emphasis: 'default',
                      onPress: props.onClearFilters,
                    },
                  ]
                : undefined
            }
          />
        </If>

        <If when={Boolean(props.error) && props.totalCount > 0}>
          <Callout
            testID={props.testID ? `${props.testID}-refresh-error` : undefined}
            tone="danger"
            surface={toFeedbackSurface(surface())}
            title={props.refreshErrorTitle ?? 'Could not refresh items'}
            message={props.error!}
            action={
              props.onRetry
                ? {
                    label: props.retryLabel ?? 'Retry',
                    emphasis: 'default',
                    tone: 'danger',
                    onPress: props.onRetry,
                  }
                : undefined
            }
          />
        </If>

        <If when={viewState() === 'ready'}>
          <Surface
            level={surface() === 'panel' ? 'group' : surface()}
            bordered={surface() !== 'canvas'}
            style={{
              overflow: 'hidden',
              ...(surface() === 'canvas'
                ? {
                    backgroundColor: 'transparent',
                    borderWidth: 0,
                  }
                : {}),
            }}
          >
            {props.children}
          </Surface>
        </If>
      </View>
    </TaskPatternScope>
  );
}
