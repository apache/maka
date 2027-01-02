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

import { cleanup, computed, effect, Text, View } from 'nsh';
import { delayed } from './delayed';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import {
  extractRuntimeSnapshotError,
  formatEmptySnapshotText,
  formatGoalMeta,
  formatRuntimeSnapshotHeaderSummary,
  goalStatusBadge,
  parseRuntimeSnapshotCounts,
  parseRuntimeSnapshotResult,
  primaryWorkDetail,
  taskItemStatus,
  taskStatusBadge,
  workItemStatus,
  workStatusBadge,
  type RuntimeSnapshotChoice,
  type RuntimeSnapshotGoal,
  type RuntimeSnapshotSectionLabels,
  type RuntimeSnapshotStatusTone,
  type RuntimeSnapshotTask,
  type RuntimeSnapshotTaskKind,
  type RuntimeSnapshotTodo,
  type RuntimeSnapshotWorkItem,
} from './runtimeSnapshotCardCore';
import { activityFailure } from './toolActivityPresentation';
import { runtimeSnapshotSectionLabels, runtimeSnapshotSummaryLabels } from './toolNativeActivity';
import {
  createToolSource,
  OriginalToolSource,
  ToolFieldDivider,
  type ToolSource,
  type ToolSourceRef,
} from './ToolSource';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveReadableToneAcross,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';

const rowTitleStyle = {
  fontSize: FONT_SIZES.secondary,
  lineHeight: 19,
};

const metaTextStyle = {
  fontSize: FONT_SIZES.small,
  lineHeight: 16,
};

function badgeColor(theme: ResolvedTheme, tone: RuntimeSnapshotStatusTone): string {
  switch (tone) {
    case 'warning':
      return resolveSurfaceStatusForeground(theme, 'sheet', 'warning');
    case 'danger':
      return resolveSurfaceStatusForeground(theme, 'sheet', 'danger');
    case 'accent':
      return resolveReadableToneAcross(
        theme.colors.accentText,
        [theme.surfaces.sheet.background, theme.surfaces.panel.background],
        { dark: theme.dark, highContrast: theme.highContrast },
      );
    case 'secondary':
      return theme.colors.secondary;
    case 'muted':
      return theme.colors.muted;
  }
}

function SectionHeading(props: { title: string; meta?: string }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'baseline',
        justifyContent: 'space-between',
        gap: 12,
        minWidth: 0,
      }}
    >
      <Text
        style={[
          {
            ...metaTextStyle,
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.muted,
            flexShrink: 0,
          },
          { userSelect: 'none' },
        ]}
      >
        {props.title}
      </Text>
      <If when={Boolean(props.meta)}>
        <Text
          style={[
            {
              ...metaTextStyle,
              color: theme().colors.muted,
              fontVariant: ['tabular-nums'],
              minWidth: 0,
              flexShrink: 1,
              textAlign: 'right',
            },
            { numberOfLines: 1, textOverflow: 'ellipsis', userSelect: 'none' },
          ]}
        >
          {props.meta!}
        </Text>
      </If>
    </View>
  );
}

function SnapshotRow(props: {
  title: string;
  trailing?: string;
  trailingColor?: string;
  emphasized?: boolean;
  tabularTrailing?: boolean;
  subtitle?: string;
  subtitleColor?: string;
  subtitleTabular?: boolean;
  note?: string;
}) {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ gap: 2, minWidth: 0 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'baseline',
          justifyContent: 'space-between',
          gap: 12,
          minWidth: 0,
        }}
      >
        <Text
          style={[
            { ...rowTitleStyle, color: theme().colors.text, flex: 1, minWidth: 0 },
            { userSelect: 'text' },
          ]}
        >
          {props.title}
        </Text>
        <If when={Boolean(props.trailing)}>
          <Text
            style={[
              {
                ...metaTextStyle,
                fontWeight: props.emphasized ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                color: props.trailingColor ?? theme().colors.muted,
                ...(props.tabularTrailing ? { fontVariant: ['tabular-nums'] as const } : {}),
                flexShrink: 0,
              },
              { userSelect: 'none' },
            ]}
          >
            {props.trailing!}
          </Text>
        </If>
      </View>
      <If when={Boolean(props.subtitle)}>
        <Text
          style={[
            {
              ...metaTextStyle,
              color: props.subtitleColor ?? theme().colors.muted,
              ...(props.subtitleTabular ? { fontVariant: ['tabular-nums'] as const } : {}),
            },
            { numberOfLines: 2, textOverflow: 'ellipsis', userSelect: 'text' },
          ]}
        >
          {props.subtitle!}
        </Text>
      </If>
      <If when={Boolean(props.note)}>
        <Text
          style={[
            { ...metaTextStyle, color: theme().colors.secondary },
            { numberOfLines: 2, textOverflow: 'ellipsis', userSelect: 'text' },
          ]}
        >
          {props.note!}
        </Text>
      </If>
    </View>
  );
}

function WorkItemRow(props: {
  item: RuntimeSnapshotWorkItem;
  labels: RuntimeSnapshotSectionLabels;
}) {
  const theme = () => useResolvedTheme();
  const badge = () => workStatusBadge(workItemStatus(props.item), props.labels);
  const subtitle = () => {
    const parts: string[] = [];
    if (props.item.memberCount > 1) parts.push(props.labels.members(props.item.memberCount));
    if (props.item.openChoiceIds.length > 0) {
      parts.push(props.labels.choices(props.item.openChoiceIds.length));
    }
    const detail = primaryWorkDetail(props.item);
    if (detail) parts.push(detail);
    return parts.join(' · ');
  };
  return (
    <SnapshotRow
      title={props.item.title}
      trailing={badge().text}
      trailingColor={badgeColor(theme(), badge().tone)}
      emphasized={badge().emphasized}
      subtitle={subtitle()}
    />
  );
}

function ChoiceRow(props: { choice: RuntimeSnapshotChoice; labels: RuntimeSnapshotSectionLabels }) {
  const meta = () =>
    [
      props.choice.optionCount > 0 ? props.labels.options(props.choice.optionCount) : '',
      props.choice.mode === 'multi' ? props.labels.multiSelect : '',
    ]
      .filter(Boolean)
      .join(' · ');
  return <SnapshotRow title={props.choice.prompt} trailing={meta()} tabularTrailing />;
}

function TaskRow(props: {
  task: RuntimeSnapshotTask;
  kind: RuntimeSnapshotTaskKind;
  labels: RuntimeSnapshotSectionLabels;
}) {
  const theme = () => useResolvedTheme();
  const badge = () => taskStatusBadge(taskItemStatus(props.task), props.labels, props.kind);
  return (
    <SnapshotRow
      title={props.task.title}
      trailing={badge().text}
      trailingColor={badgeColor(theme(), badge().tone)}
      emphasized={badge().emphasized}
      subtitle={props.task.lastError}
      subtitleColor={badgeColor(theme(), 'danger')}
    />
  );
}

function GoalBlock(props: { goal: RuntimeSnapshotGoal; labels: RuntimeSnapshotSectionLabels }) {
  const theme = () => useResolvedTheme();
  const badge = () => goalStatusBadge(props.goal, props.labels);
  return (
    <SnapshotRow
      title={props.goal.objective}
      trailing={badge().text}
      trailingColor={badgeColor(theme(), badge().tone)}
      emphasized={badge().emphasized}
      subtitle={formatGoalMeta(props.goal, props.labels)}
      subtitleTabular
      note={props.goal.note}
    />
  );
}

function TodoRow(props: { todo: RuntimeSnapshotTodo }) {
  const theme = () => useResolvedTheme();
  const active = () => props.todo.status === 'in_progress';
  return (
    <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 6, minWidth: 0 }}>
      <View style={{ paddingTop: 3, flexShrink: 0 }}>
        <Icon
          name={active() ? 'statusRecorded' : 'statusPending'}
          size={12}
          color={active() ? badgeColor(theme(), 'accent') : theme().colors.muted}
        />
      </View>
      <Text
        style={[
          { ...rowTitleStyle, color: theme().colors.text, flex: 1, minWidth: 0 },
          { userSelect: 'text' },
        ]}
      >
        {props.todo.content}
      </Text>
    </View>
  );
}

function OriginalSnapshotDetails(props: {
  args: ToolSourceRef | null;
  outputSource: ToolSource | null;
  sessionId: string;
  through: number;
}) {
  const host = useHost();
  const argsSource = props.args
    ? createToolSource(host, props.args, props.sessionId, props.through)
    : null;
  return (
    <View style={{ gap: 8, minWidth: 0 }}>
      <If when={argsSource !== null}>
        <OriginalToolSource source={argsSource!} label={tr('Original arguments')} />
      </If>
      <If when={props.outputSource !== null}>
        <If when={argsSource !== null}>
          <ToolFieldDivider />
        </If>
        <OriginalToolSource
          source={props.outputSource!}
          label={tr('Original result')}
          tone="output"
        />
      </If>
    </View>
  );
}

export function RuntimeSnapshotHeaderSummary(props: {
  reference: ToolSourceRef;
  sessionId: string;
  through: number;
  onSummary(text: string): void;
}) {
  const host = useHost();
  const countsSource = createToolSource(host, props.reference, props.sessionId, props.through, [
    'counts',
  ]);
  const summary = computed(() => {
    if (!countsSource.complete() || countsSource.error()) return '';
    const parsed = parseRuntimeSnapshotCounts(countsSource.json());
    return parsed ? formatRuntimeSnapshotHeaderSummary(parsed, runtimeSnapshotSummaryLabels()) : '';
  });
  effect(() => {
    props.onSummary(summary());
  });
  cleanup(() => {
    props.onSummary('');
  });
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <If when={summary() !== ''}>
      <Text
        accessibilityElementsHidden
        style={[
          { ...captionStyle(), color: theme().colors.muted, flexShrink: 0 },
          { userSelect: 'none' },
        ]}
      >
        ·
      </Text>
      <Text
        style={[
          {
            ...captionStyle(),
            color: theme().colors.muted,
            minWidth: 0,
            flexShrink: 1,
          },
          { numberOfLines: 1, textOverflow: 'ellipsis' },
        ]}
      >
        {summary()}
      </Text>
    </If>
  );
}

export function RuntimeSnapshotToolCard(props: {
  args: ToolSourceRef | null;
  output: ToolSourceRef | null;
  sessionId: string;
  through: number;
  original(): boolean;
  isError: boolean;
  pendingLabel?: () => string;
}) {
  const host = useHost();
  const outputSource = props.output
    ? createToolSource(host, props.output, props.sessionId, props.through)
    : null;

  const outputValue = computed(() =>
    outputSource?.complete() && !outputSource.error()
      ? outputSource.format() === 'json'
        ? outputSource.json()
        : outputSource.content()
      : null,
  );
  const snapshot = computed(() =>
    props.isError ? null : parseRuntimeSnapshotResult(outputValue()),
  );
  const failureMessage = computed(() => {
    const sourceError = outputSource?.error();
    if (sourceError) return sourceError;
    if (!props.isError) return null;
    if (outputSource && !outputSource.complete()) return null;
    const raw = outputValue();
    const projected = activityFailure(raw);
    if (projected?.kind === 'failure') return projected.message;
    return extractRuntimeSnapshotError(raw) ?? tr('Runtime snapshot failed');
  });
  const ready = () => !outputSource || outputSource.complete() || !!outputSource.error();
  const showLoading = delayed(() => !ready(), LOADING_DELAY_MS);
  const labels = computed(runtimeSnapshotSectionLabels);

  const sections = computed(() => {
    const data = snapshot();
    if (!data || data.isEmpty) return [];
    const list: Array<'workItems' | 'openChoices' | 'schedules' | 'discovery' | 'goal' | 'todos'> =
      [];
    if (data.workItems.length > 0 || data.counts.workItems.omitted > 0) list.push('workItems');
    if (data.openChoices.length > 0 || data.counts.openChoices.omitted > 0) {
      list.push('openChoices');
    }
    if (data.schedules.length > 0 || data.counts.schedules.omitted > 0) list.push('schedules');
    if (data.discovery.length > 0 || data.counts.discovery.omitted > 0) list.push('discovery');
    if (data.goal !== null || (data.counts.hasActiveGoal && data.counts.goalOmitted)) {
      list.push('goal');
    }
    if (data.todos.length > 0 || data.counts.todos.omitted > 0) list.push('todos');
    return list;
  });

  const countMeta = (total: number, omitted: number) => {
    const parts: string[] = [];
    if (total > 0) parts.push(String(total));
    if (omitted > 0) parts.push(labels().omitted(omitted));
    return parts.join(' · ');
  };

  const todoMeta = () => {
    const data = snapshot();
    if (!data) return '';
    const { total, completed, omitted } = data.counts.todos;
    const parts: string[] = [];
    if (total > 0) parts.push(`${completed}/${total}`);
    if (omitted > 0) parts.push(labels().omitted(omitted));
    return parts.join(' · ');
  };

  const canRenderStructured = () => snapshot() !== null || failureMessage() !== null;

  return (
    <If
      when={props.original()}
      else={
        <If
          when={outputSource !== null || props.isError}
          else={
            <Text
              style={[
                { ...rowTitleStyle, color: useResolvedTheme().colors.secondary },
                { userSelect: 'none' },
              ]}
            >
              {props.pendingLabel?.() ?? tr('Not completed')}
            </Text>
          }
        >
          <If
            when={ready()}
            else={
              <If when={showLoading()}>
                <LoadingIndicator
                  label={tr('Reading details…')}
                  color={useResolvedTheme().colors.muted}
                />
              </If>
            }
          >
            <If
              when={canRenderStructured()}
              else={
                <OriginalToolSource
                  source={outputSource!}
                  label={tr('Original result')}
                  tone="output"
                />
              }
            >
              <If
                when={failureMessage() !== null}
                else={
                  <If
                    when={snapshot()!.isEmpty}
                    else={
                      <View style={{ gap: 10, minWidth: 0 }}>
                        <Each of={sections()} key={(section) => section}>
                          {(section, index) => (
                            <View style={{ gap: 10, minWidth: 0 }}>
                              <If when={index() > 0}>
                                <ToolFieldDivider />
                              </If>
                              <If when={section() === 'workItems'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading
                                    title={labels().sectionTasks}
                                    meta={countMeta(
                                      snapshot()!.counts.workItems.total,
                                      snapshot()!.counts.workItems.omitted,
                                    )}
                                  />
                                  <View style={{ gap: 8, minWidth: 0 }}>
                                    <Each of={snapshot()!.workItems} key={(item) => item.id}>
                                      {(item) => <WorkItemRow item={item()} labels={labels()} />}
                                    </Each>
                                  </View>
                                </View>
                              </If>
                              <If when={section() === 'openChoices'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading
                                    title={labels().sectionChoices}
                                    meta={countMeta(
                                      snapshot()!.counts.openChoices.total,
                                      snapshot()!.counts.openChoices.omitted,
                                    )}
                                  />
                                  <View style={{ gap: 6, minWidth: 0 }}>
                                    <Each of={snapshot()!.openChoices} key={(item) => item.id}>
                                      {(item) => <ChoiceRow choice={item()} labels={labels()} />}
                                    </Each>
                                  </View>
                                </View>
                              </If>
                              <If when={section() === 'schedules'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading
                                    title={labels().sectionAutomations}
                                    meta={countMeta(
                                      snapshot()!.counts.schedules.total,
                                      snapshot()!.counts.schedules.omitted,
                                    )}
                                  />
                                  <View style={{ gap: 8, minWidth: 0 }}>
                                    <Each of={snapshot()!.schedules} key={(item) => item.id}>
                                      {(item) => (
                                        <TaskRow task={item()} kind="schedules" labels={labels()} />
                                      )}
                                    </Each>
                                  </View>
                                </View>
                              </If>
                              <If when={section() === 'discovery'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading
                                    title={labels().sectionDiscovery}
                                    meta={countMeta(
                                      snapshot()!.counts.discovery.total,
                                      snapshot()!.counts.discovery.omitted,
                                    )}
                                  />
                                  <View style={{ gap: 8, minWidth: 0 }}>
                                    <Each of={snapshot()!.discovery} key={(item) => item.id}>
                                      {(item) => (
                                        <TaskRow task={item()} kind="discovery" labels={labels()} />
                                      )}
                                    </Each>
                                  </View>
                                </View>
                              </If>
                              <If when={section() === 'goal'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading title={labels().sectionGoal} />
                                  <If
                                    when={snapshot()!.goal !== null}
                                    else={
                                      <Text
                                        style={[
                                          {
                                            ...metaTextStyle,
                                            color: useResolvedTheme().colors.muted,
                                          },
                                          { userSelect: 'none' },
                                        ]}
                                      >
                                        {labels().goalOmitted}
                                      </Text>
                                    }
                                  >
                                    <GoalBlock goal={snapshot()!.goal!} labels={labels()} />
                                  </If>
                                </View>
                              </If>
                              <If when={section() === 'todos'}>
                                <View style={{ gap: 6, minWidth: 0 }}>
                                  <SectionHeading title={labels().sectionTodos} meta={todoMeta()} />
                                  <View style={{ gap: 5, minWidth: 0 }}>
                                    <Each of={snapshot()!.todos} key={(item) => item.id}>
                                      {(item) => <TodoRow todo={item()} />}
                                    </Each>
                                  </View>
                                </View>
                              </If>
                            </View>
                          )}
                        </Each>
                        <If when={snapshot()!.truncated}>
                          <ToolFieldDivider />
                          <Text
                            style={[
                              { ...metaTextStyle, color: useResolvedTheme().colors.muted },
                              { userSelect: 'none' },
                            ]}
                          >
                            {snapshot()!.budgetTruncated
                              ? labels().budgetTruncatedNote
                              : labels().truncatedNote}
                          </Text>
                        </If>
                      </View>
                    }
                  >
                    <Text
                      style={[
                        { ...rowTitleStyle, color: useResolvedTheme().colors.secondary },
                        { userSelect: 'none' },
                      ]}
                    >
                      {formatEmptySnapshotText(snapshot()!.counts.todos.completed, labels())}
                    </Text>
                  </If>
                }
              >
                <Text
                  style={[
                    { ...rowTitleStyle, color: badgeColor(useResolvedTheme(), 'danger') },
                    { userSelect: 'text' },
                  ]}
                >
                  {failureMessage()!}
                </Text>
              </If>
            </If>
          </If>
        </If>
      }
    >
      <OriginalSnapshotDetails
        args={props.args}
        outputSource={outputSource}
        sessionId={props.sessionId}
        through={props.through}
      />
    </If>
  );
}
