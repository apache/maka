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
  computed,
  effect,
  inputAction,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
  type ViewRef,
  type ViewStyle,
} from 'nsh';
import { Popover } from 'nsh/base';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  SearchClearButton,
  SegmentedControl,
  StatusDot as MakaStatusDot,
  darkBackground,
  dropdownMotionConfig,
  layeredColor,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveHeaderControlStyle,
  resolveInputBorderRadius,
  resolveInteractiveSurfaceTextColors,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSectionHeaderStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
  type StatusDotTone,
} from '@maka-agent/ui';
import { Header, type BrowserHeader } from './WorkbenchHeader';
import { RoomHomeLabel } from './RoomAgentLabels';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/generated/methods';
import type {
  AgentRoomMember,
  AgentScheduleChange,
  AgentScheduleCounts,
  AgentScheduleResult,
  AgentScheduleSummary,
  AgentScheduledDetail,
  AgentScheduledSummary,
  AgentSchedules,
  AgentSession,
  AutomationDelivery,
  IntervalCadence,
  Misfire,
  Outcome,
  Schedule,
} from '../../../../packages/plugin-sdk/src/generated/runtime';

type AgentScheduleScriptTestResult = ServiceMethods['agent']['testScheduleScript']['output'];
import {
  applyDraftTimeZoneChange,
  buildDraftSchedule,
  countAutomations,
  canBulkClearFinishedAutomations,
  createEditorDraft,
  deriveAutomationTitle,
  filterAutomations,
  formatDateValue,
  formatDateTimeLocalized,
  formatIntervalTextLocalized,
  formatScheduleCaptionLocalized,
  formatTimeValue,
  hasActiveAutomationSearch,
  isAutomationTargetSession,
  isDraftDirty,
  isFinishedStatus,
  isValidTimeZone,
  localTimeZone,
  msToWallClock,
  scheduleOutcomeLabelKey,
  scheduleStatusLabelKey,
  shouldResetClearFinishedConfirmation,
  supportedTimeZones,
  validateAndBuildInput,
  validateAndBuildRoomInput,
  workspaceLabel,
  type AutomationTab,
  type DeliveryMode,
  type DraftErrors,
  type EditorDraft,
  type IntervalUnit,
  type RepeatKind,
  type TriggerKind,
} from './automationsCore';
import { useHost } from './host';
import {
  extractRoomMentionIdsForDelivery,
  formatRoomPreviewText,
  isHumanRoomMember,
  roomMemberId,
  stripInlineMention,
} from './roomMessage';
import { watchSchedulePages } from './scheduleList';
import { Icon, type IconName } from './Icon';
import { LoadingIndicator } from './Loading';
import { appUpdater } from './appUpdater';
import { hasOpenModalSurface } from './ModalDialog';
import { currentLocale, tr, type MessageKey } from './locale';
import { SettingsDiscard, SettingsSwitchControl } from './SettingsPage';
import { settingsValue } from './settingsOperations';
import { createText, errorText, isObservationCancelled, message, renderText } from './text';
import { toast } from './toastStore';
function resolveCodeTextStyle(theme: ResolvedTheme) {
  return {
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}

function resolveInputTextStyle(theme: ResolvedTheme) {
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  return {
    fontSize: touch ? 16 : FONT_SIZES.body,
    lineHeight: theme.terminal ? 16 : touch ? 22 : 20,
  };
}

function ActionButton(props: {
  label: string;
  accessibilityLabel?: string;
  onPress(): void;
  disabled?: boolean;
  loading?: boolean;
  tone?: 'primary' | 'default' | 'quiet' | 'danger';
  primaryDanger?: boolean;
  icon?: IconName;
  iconOnly?: boolean;
  tooltip?: string;
  style?: ViewStyle;
}) {
  const theme = () => useResolvedTheme();
  const emphasis = () => {
    if (props.primaryDanger) return 'primary' as const;
    if (props.tone === 'primary') return 'primary' as const;
    if (props.tone === 'quiet') return 'quiet' as const;
    return 'default' as const;
  };
  const buttonTone = () => (props.tone === 'danger' ? ('danger' as const) : ('neutral' as const));
  return (
    <Button
      emphasis={emphasis()}
      tone={buttonTone()}
      size="sm"
      surface="panel"
      icon={props.icon}
      label={props.iconOnly ? undefined : props.label}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      pressScale={props.iconOnly ? 'icon' : 'default'}
      tooltip={props.tooltip ?? (props.iconOnly ? props.label : undefined)}
      disabled={props.disabled}
      loading={props.loading}
      onPress={props.onPress}
      style={[
        props.iconOnly
          ? {
              minWidth: theme().terminal ? 28 : 28,
              minHeight: 28,
              height: 28,
              paddingHorizontal: 6,
              paddingVertical: 0,
            }
          : {
              minHeight: 28,
              paddingVertical: 0,
            },
        props.style,
      ]}
    />
  );
}

export type AutomationsProps = {
  selected(): string | null;
  sessionFilter(): string | null;
  clearSessionFilter(): void;
  browserHeader(): BrowserHeader;
  titleSlot?(): JSX.Element | undefined;
  commands(): void;
  openConversation(id: string, homeRoomSessionId?: string | null): void;
  registerLeaveGuard?(guard: ((after: () => void, onCancel?: () => void) => boolean) | null): void;
};

export type ScriptTestState =
  | { kind: 'idle' }
  | { kind: 'running'; key: string }
  | {
      kind: 'done';
      key: string;
      ok: boolean;
      triggered: boolean | null;
      stdout: string;
      stderr: string;
      error: string | null;
      durationMs: number;
    }
  | { kind: 'failed'; key: string; message: string };

export function scriptTestKey(
  sessionId: string | null,
  source: string,
  taskId?: string | null,
): string {
  return `${sessionId ?? ''}\0${taskId ?? ''}\0${source}`;
}

export type EditorSession = {
  mode: 'create' | 'edit' | 'duplicate';
  detail: AgentScheduledDetail | null;
  initial: EditorDraft;
};

export type RoomScheduleEditorTarget = {
  id: string;
  title: string;
  members(): readonly AgentRoomMember[];
  name(id: string): string;
};

const WEEKDAY_KEYS: readonly MessageKey[] = [
  'Weekday Mon short',
  'Weekday Tue short',
  'Weekday Wed short',
  'Weekday Thu short',
  'Weekday Fri short',
  'Weekday Sat short',
  'Weekday Sun short',
];

const CRON_PRESETS: readonly (readonly [string, MessageKey])[] = [
  ['0 9 * * 1-5', 'Cron preset weekdays 9am'],
  ['0 * * * *', 'Cron preset hourly'],
  ['0 9 * * 1', 'Cron preset monday 9am'],
];

export function formatDateTime(at: number, timeZone?: string) {
  return formatDateTimeLocalized(at, currentLocale(), timeZone);
}

function formatIntervalText(everySeconds: number): string {
  return formatIntervalTextLocalized(everySeconds, (key, values) => tr(key as MessageKey, values));
}

export function formatScheduleCaption(
  schedule: AgentScheduleSummary | Schedule,
  timeZone: string,
  localTz: string,
): string {
  return formatScheduleCaptionLocalized(
    schedule,
    timeZone,
    localTz,
    currentLocale(),
    (key, values) => tr(key as MessageKey, values),
  );
}

export const statusLabelKey = scheduleStatusLabelKey;
export const outcomeLabelKey = scheduleOutcomeLabelKey;

function outcomeIcon(theme: ResolvedTheme, outcome: Outcome): { name: IconName; color: string } {
  switch (outcome) {
    case 'failed':
      return { name: 'statusError', color: theme.colors.danger };
    case 'blocked':
      return { name: 'statusStopped', color: theme.colors.muted };
    default:
      return { name: 'statusSuccess', color: theme.colors.accentText };
  }
}

export function StatusDot(props: {
  status: AgentScheduledSummary['status'];
  hasError?: boolean;
  pending?: boolean;
}) {
  const finished = () => isFinishedStatus(props.status);
  const tone = (): StatusDotTone => {
    if (props.hasError) return 'danger';
    if (finished()) return 'muted';
    if (props.pending || props.status === 'active') return 'accent';
    return 'muted';
  };
  return <MakaStatusDot tone={tone()} ring={finished()} />;
}

function SegmentedBar<T extends string>(props: {
  value: T;
  options: readonly { value: T; label: string; count?: number }[];
  disabled?: boolean;
  fullWidth?: boolean;
  change(value: T): void;
}) {
  return (
    <SegmentedControl
      size="sm"
      fullWidth={props.fullWidth}
      options={props.options}
      value={props.value}
      disabled={props.disabled}
      onChange={props.change}
    />
  );
}

function FieldLabel(props: {
  label: string;
  hint?: string;
  error?: string;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  return (
    <View style={{ gap: 6 }}>
      <Text
        style={{
          color: theme().colors.secondary,
          fontSize: FONT_SIZES.secondary,
          fontWeight: FONT_WEIGHTS.medium,
        }}
      >
        {props.label}
      </Text>
      {props.children}
      <If when={props.error}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}>
          {props.error}
        </Text>
      </If>
      <If when={!props.error && props.hint}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
          {props.hint}
        </Text>
      </If>
    </View>
  );
}

function fieldBoxStyle(error?: boolean): ViewStyle {
  const theme = () => useResolvedTheme();
  return {
    borderWidth: theme().geometry.lineWidth,
    borderColor: error ? theme().colors.danger : theme().colors.line,
    borderRadius: resolveInputBorderRadius(theme()),
    backgroundColor: theme().colors.background,
    paddingHorizontal: 10,
    paddingVertical: 5,
    height: 32,
  };
}

function fieldInputStyle(error?: boolean, monospace?: boolean) {
  const theme = () => useResolvedTheme();
  return {
    ...fieldBoxStyle(error),
    color: theme().colors.text,
    ...(monospace ? resolveCodeTextStyle(theme()) : resolveInputTextStyle(theme())),
    placeholderColor: theme().colors.muted,
  };
}

function QuickChip(props: {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const chipText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', {
      includeSelected: true,
      backdrop: theme().colors.background,
    });
  return (
    <Button
      emphasis="default"
      surface="panel"
      fill={theme().colors.background}
      accessibilityLabel={props.label}
      selected={props.active}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{
        minHeight: 28,
        paddingHorizontal: 9,
        paddingVertical: 4,
        borderRadius: resolveThemeNominalRadius(theme(), PILL),
        borderWidth: theme().geometry.lineWidth,
        borderColor: props.active ? theme().colors.accent : theme().colors.line,
        backgroundColor: props.active
          ? layeredColor(
              theme().colors.background,
              theme().colors.text,
              'selected',
              theme().dark,
              theme().highContrast,
            )
          : theme().colors.background,
      }}
      focusStyle={resolveFocusRingStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          color: props.active ? chipText().text : chipText().secondary,
          fontWeight: props.active ? FONT_WEIGHTS.medium : undefined,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

function SessionPicker(props: {
  value: string | null;
  sessions(): readonly AgentSession[];
  hasMore(): boolean;
  loadingMore(): boolean;
  autoLoadPaused(): boolean;
  loadError(): string;
  loadMore(): void;
  retryLoad(): void;
  onOpen?(): void;
  error?: string;
  disabled?: boolean;
  change(sessionId: string): void;
}) {
  const theme = () => useResolvedTheme();
  const fieldText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', {
      backdrop: theme().colors.background,
    });
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const open = signal(false);
  const query = signal('');
  const choices = computed(() => props.sessions().filter(isAutomationTargetSession));
  const current = computed(() => choices().find((s) => s.id === props.value) ?? null);
  const filtered = computed(() => {
    const needle = query().trim().toLowerCase();
    if (!needle) return choices();
    return choices().filter(
      (s) =>
        s.title.toLowerCase().includes(needle) ||
        s.homeRoomTitle?.toLowerCase().includes(needle) ||
        workspaceLabel(s.workspace.path).toLowerCase().includes(needle),
    );
  });

  // Automatically load additional pages when searching returns few matches so
  // users never face a manual "Load more conversations" button.
  effect(() => {
    if (
      open() &&
      query().trim() &&
      filtered().length < 8 &&
      props.hasMore() &&
      !props.loadingMore() &&
      !props.autoLoadPaused()
    ) {
      props.loadMore();
    }
  });

  return (
    <FieldLabel label={tr('Target conversation')} error={props.error}>
      <Popover
        open={open()}
        {...dropdownMotionConfig(theme())}
        onOpenChange={({ open: next }) => {
          open.set(next);
          if (!next) query.set('');
          if (next) {
            props.onOpen?.();
            if (
              props.hasMore() &&
              choices().length < 25 &&
              !props.loadingMore() &&
              !props.autoLoadPaused()
            ) {
              props.loadMore();
            }
          }
        }}
        placement="bottom"
        align="start"
        offset={4}
        margin={8}
        popupStyle={{
          ...resolveFloatingSurfaceStyle(theme()),
          width: 380,
          maxHeight: 340,
          padding: 8,
          gap: 8,
        }}
        trigger={
          <Button
            accessibilityLabel={tr('Target conversation')}
            disabled={props.disabled}
            style={{
              ...fieldBoxStyle(Boolean(props.error)),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              height: 34,
            }}
            emphasis="default"
            surface="panel"
            fill={theme().colors.background}
            focusStyle={{ borderColor: theme().colors.accent }}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <View
              style={[
                { flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 6 },
                { pointerEvents: 'none' },
              ]}
            >
              <Text
                style={[
                  {
                    ...resolveReadingTextStyle(theme()),
                    color: current() ? fieldText().text : fieldText().muted,
                    flexShrink: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {current()?.title || tr('Choose a target conversation')}
              </Text>
              <RoomHomeLabel title={() => current()?.homeRoomTitle} />
              <If when={current()?.workspace.path && !current()?.homeRoomTitle}>
                <Text
                  style={[
                    {
                      ...resolveSecondaryTextStyle(theme()),
                      color: fieldText().muted,
                      flexShrink: 0,
                    },
                    { numberOfLines: 1 },
                  ]}
                >
                  {workspaceLabel(current()!.workspace.path)}
                </Text>
              </If>
            </View>
            <Icon name="down" color={fieldText().muted} size={14} />
          </Button>
        }
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Input
            autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
            accessibilityLabel={tr('Search conversations…')}
            value={query()}
            placeholder={tr('Search conversations…')}
            onChange={({ value }) => query.set(value)}
            autoCapitalize="none"
            autoCorrect={false}
            style={{ ...fieldInputStyle(), flex: 1, height: 30 }}
            focusStyle={{ borderColor: theme().colors.accent }}
          />
        </View>
        <Scroll style={{ maxHeight: 260, minHeight: 0 }} contentStyle={{ gap: 2 }}>
          <If when={filtered().length === 0}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.muted,
                padding: 10,
              }}
            >
              {props.loadingMore() ? tr('Loading…') : tr('No matching conversations')}
            </Text>
          </If>
          <Each of={filtered()} key={(item) => item.id}>
            {(item) => {
              const selected = () => item().id === props.value;
              return (
                <Button
                  accessibilityLabel={item().title}
                  selected={selected()}
                  onPress={() => {
                    props.change(item().id);
                    open.set(false);
                    query.set('');
                  }}
                  emphasis="quiet"
                  surface="floating"
                  style={{
                    minHeight: 32,
                    paddingHorizontal: 8,
                    paddingVertical: 6,
                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                    backgroundColor: selected()
                      ? theme().surfaces.floating.states.selected
                      : 'transparent',
                  }}
                  focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                >
                  <View style={[{ flex: 1, minWidth: 0, gap: 1 }, { pointerEvents: 'none' }]}>
                    <Text
                      style={[
                        {
                          ...resolveReadingTextStyle(theme()),
                          color: floatingText().text,
                          fontWeight: selected() ? FONT_WEIGHTS.medium : undefined,
                        },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {item().title || tr('Untitled conversation')}
                    </Text>
                    <Text
                      style={[
                        { ...resolveSecondaryTextStyle(theme()), color: floatingText().muted },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {workspaceLabel(item().workspace.path)}
                    </Text>
                  </View>
                  <RoomHomeLabel title={() => item().homeRoomTitle} />
                  <If when={selected()}>
                    <Icon name="check" color={floatingText().accent} size={14} />
                  </If>
                </Button>
              );
            }}
          </Each>
          <If when={props.loadError()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                padding: 8,
              }}
            >
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: theme().colors.danger,
                  flex: 1,
                }}
              >
                {props.loadError()}
              </Text>
              <ActionButton
                label={tr('Retry')}
                tone="quiet"
                disabled={props.loadingMore()}
                onPress={props.retryLoad}
              />
            </View>
          </If>
        </Scroll>
      </Popover>
    </FieldLabel>
  );
}

function TimeZonePicker(props: {
  value: string;
  localTz: string;
  error?: string;
  disabled?: boolean;
  change(tz: string): void;
}) {
  const theme = () => useResolvedTheme();
  const fieldText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', {
      backdrop: theme().colors.background,
    });
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const open = signal(false);
  const query = signal('');
  const allZones = supportedTimeZones();
  const filtered = computed(() => {
    const needle = query().trim().toLowerCase();
    const list = needle ? allZones.filter((zone) => zone.toLowerCase().includes(needle)) : allZones;
    return list.slice(0, 80);
  });

  return (
    <FieldLabel label={tr('Automation time zone')} error={props.error}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Popover
          open={open()}
          onOpenChange={({ open: next }) => {
            open.set(next);
            if (!next) query.set('');
          }}
          placement="bottom"
          align="start"
          offset={4}
          margin={8}
          {...dropdownMotionConfig(theme(), 'bottom', 'start')}
          popupStyle={{
            ...resolveFloatingSurfaceStyle(theme()),
            width: 300,
            maxHeight: 300,
            padding: 8,
            gap: 6,
          }}
          trigger={
            <Button
              accessibilityLabel={tr('Automation time zone')}
              disabled={props.disabled}
              style={{
                ...fieldBoxStyle(Boolean(props.error)),
                flex: 1,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                height: 32,
              }}
              emphasis="default"
              surface="panel"
              fill={theme().colors.background}
              focusStyle={{ borderColor: theme().colors.accent }}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text
                style={[
                  {
                    ...resolveReadingTextStyle(theme()),
                    color: fieldText().text,
                    flex: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {props.value}
              </Text>
              <Icon name="down" color={fieldText().muted} size={14} />
            </Button>
          }
        >
          <Input
            autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
            value={query()}
            placeholder={tr('Search time zone…')}
            onChange={({ value }) => query.set(value)}
            autoCapitalize="none"
            autoCorrect={false}
            style={{ ...fieldInputStyle(), height: 30 }}
            focusStyle={{ borderColor: theme().colors.accent }}
          />
          <Scroll style={{ maxHeight: 230, minHeight: 0 }} contentStyle={{ gap: 2 }}>
            <Each of={filtered()} key={(zone) => zone}>
              {(zone) => {
                const active = () => zone() === props.value;
                return (
                  <Button
                    accessibilityLabel={zone()}
                    selected={active()}
                    onPress={() => {
                      props.change(zone());
                      open.set(false);
                      query.set('');
                    }}
                    emphasis="quiet"
                    surface="floating"
                    style={{
                      minHeight: 28,
                      paddingHorizontal: 8,
                      paddingVertical: 5,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      backgroundColor: active()
                        ? theme().surfaces.floating.states.selected
                        : 'transparent',
                    }}
                    focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                  >
                    <Text
                      style={{ ...resolveSecondaryTextStyle(theme()), color: floatingText().text }}
                    >
                      {zone()}
                    </Text>
                    <If when={active()}>
                      <Icon name="check" color={floatingText().accent} size={13} />
                    </If>
                  </Button>
                );
              }}
            </Each>
          </Scroll>
        </Popover>
        <If when={props.value !== props.localTz}>
          <ActionButton
            label={tr('Use local time zone')}
            tone="quiet"
            disabled={props.disabled}
            onPress={() => props.change(props.localTz)}
          />
        </If>
      </View>
    </FieldLabel>
  );
}

function ScriptTestOutput(props: { state(): ScriptTestState }) {
  const theme = () => useResolvedTheme();
  const failedState = () => {
    const s = props.state();
    return s.kind === 'failed' ? s : null;
  };
  const doneState = () => {
    const s = props.state();
    return s.kind === 'done' ? s : null;
  };
  return (
    <>
      <If when={props.state().kind === 'running'}>
        <LoadingIndicator label={tr('Testing script…')} color={theme().colors.muted} />
      </If>
      <If when={failedState()}>
        {(s) => (
          <View
            style={{
              padding: 10,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
              gap: 4,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.danger,
                userSelect: 'text',
              }}
            >
              {s().message}
            </Text>
          </View>
        )}
      </If>
      <If when={doneState()}>
        {(s) => (
          <View
            style={{
              padding: 10,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: s().ok ? theme().colors.lineSoft : theme().colors.danger,
              gap: 6,
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Icon
                name={s().ok ? (s().triggered ? 'statusSuccess' : 'statusPending') : 'statusError'}
                color={
                  s().ok
                    ? s().triggered
                      ? theme().colors.accentText
                      : theme().colors.secondary
                    : theme().colors.danger
                }
                size={14}
              />
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: s().ok ? theme().colors.text : theme().colors.danger,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {s().ok
                  ? tr(s().triggered ? 'Script test matched' : 'Script test not matched')
                  : tr('Script reported an error')}
              </Text>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
                {s().durationMs} ms
              </Text>
            </View>
            <If when={s().error}>
              <Text
                style={{
                  ...resolveCodeTextStyle(theme()),
                  fontSize: FONT_SIZES.caption,
                  color: theme().colors.danger,
                  userSelect: 'text',
                }}
              >
                {s().error}
              </Text>
            </If>
            <If when={s().stdout.trim()}>
              <Text
                style={{
                  ...resolveCodeTextStyle(theme()),
                  fontSize: FONT_SIZES.caption,
                  color: theme().colors.secondary,
                  userSelect: 'text',
                }}
              >
                {s().stdout.trim()}
              </Text>
            </If>
            <If when={s().stderr.trim()}>
              <Text
                style={{
                  ...resolveCodeTextStyle(theme()),
                  fontSize: FONT_SIZES.caption,
                  color: theme().colors.danger,
                  userSelect: 'text',
                }}
              >
                {s().stderr.trim()}
              </Text>
            </If>
          </View>
        )}
      </If>
    </>
  );
}

export function AutomationEditor(props: {
  session: EditorSession;
  draft(): EditorDraft;
  sessions(): readonly AgentSession[];
  hasMoreSessions(): boolean;
  loadingSessions(): boolean;
  sessionAutoLoadPaused(): boolean;
  sessionLoadError(): string;
  loadMoreSessions(): void;
  retrySessions(): void;
  onOpenSessions(): void;
  pending(): boolean;
  saveError(): string;
  conflict(): boolean;
  onDraftChange(next: EditorDraft): void;
  onSave(change: AgentScheduleChange): Promise<boolean>;
  onReloadConflict(): void;
  onCancel(): void;
  onTestScript(sessionId: string, source: string, taskId?: string | null): Promise<void>;
  scriptTest(): ScriptTestState;
  room?: RoomScheduleEditorTarget;
}) {
  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', { includeSelected: true });
  const host = useHost();
  const localTz = localTimeZone();
  const focused = signal(false);
  effect(() => {
    if (!focused()) return;
    return keymap.bind(
      'escape',
      () => {
        if (!hasOpenModalSurface() && !props.pending()) props.onCancel();
      },
      { when: 'always' },
    );
  });
  const draft = props.draft;
  const patch = (partial: Partial<EditorDraft>) => {
    const next = { ...draft(), ...partial };
    props.onDraftChange(next);
    if (submitted()) fieldErrors.set(validateDraft(next).errors);
  };

  const selectedSession = (id = draft().sessionId) =>
    props
      .sessions()
      .filter(isAutomationTargetSession)
      .find((session) => session.id === id);

  const validateDraft = (next: EditorDraft) => {
    const existing = props.session.mode === 'edit' ? props.session.detail : null;
    return props.room
      ? validateAndBuildRoomInput(next, props.room.id, existing, Date.now())
      : validateAndBuildInput(next, selectedSession(next.sessionId), existing, Date.now());
  };

  const roomMentionIds = () =>
    new Set([...draft().mentions, ...extractRoomMentionIdsForDelivery(draft().intentBody)]);
  const roomMentionOptions = () => {
    if (!props.room) return [];
    const seen = new Set<string>();
    const options: { id: string; label: string }[] = [];
    for (const member of props.room.members()) {
      if (member.unavailable || member.archived || isHumanRoomMember(member)) continue;
      const id = roomMemberId(member);
      if (id === props.room.id || seen.has(id)) continue;
      seen.add(id);
      options.push({ id, label: props.room.name(id) || member.title });
    }
    for (const id of roomMentionIds()) {
      if (seen.has(id)) continue;
      seen.add(id);
      options.push({ id, label: props.room.name(id) || id });
    }
    return options;
  };
  const toggleRoomMention = (id: string) => {
    if (props.pending()) return;
    const body = draft().intentBody;
    if (roomMentionIds().has(id)) {
      const mentionedInline = extractRoomMentionIdsForDelivery(body).includes(id);
      patch({
        mentions: draft().mentions.filter((entry) => entry !== id),
        intentBody: mentionedInline ? stripInlineMention(body, id).trimEnd() : body,
      });
      return;
    }
    patch({ mentions: [...draft().mentions, id] });
  };

  const submitted = signal(false);
  const fieldErrors = signal<DraftErrors>({});
  const hasAdvancedValues = () => {
    const d = props.session.initial;
    return (
      d.timezone !== localTz ||
      d.misfire !== 'skip' ||
      Boolean(d.maxFires.trim()) ||
      Boolean(d.expiresDate.trim()) ||
      d.intervalCadence !== 'fixed'
    );
  };
  const advancedOpen = signal(hasAdvancedValues());

  // Live backend schedule preview (validates Cron & computes exact next runs in target TZ).
  const previewRuns = signal<number[]>([]);
  const previewError = signal('');
  const previewLoading = signal(false);
  let previewGen = 0;
  let previewTimer: ReturnType<typeof setTimeout> | undefined;
  let alive = true;
  cleanup(() => {
    alive = false;
    clearTimeout(previewTimer);
  });

  effect(() => {
    const d = draft();
    const kind = d.triggerKind;
    // Track relevant schedule inputs reactively.
    const key =
      kind === 'cron'
        ? `cron:${d.cronExpression}:${d.timezone}`
        : kind === 'once'
          ? `once:${d.onceDate}:${d.onceTime}:${d.timezone}`
          : kind === 'repeat'
            ? `repeat:${d.repeatKind}:${d.repeatTime}:${d.repeatWeekday}:${d.repeatDayOfMonth}:${d.intervalAmount}:${d.intervalUnit}:${d.intervalCadence}:${d.timezone}`
            : '';
    clearTimeout(previewTimer);
    if (!key || kind === 'script') {
      previewRuns.set([]);
      previewError.set('');
      previewLoading.set(false);
      return;
    }
    const built = buildDraftSchedule(
      d,
      props.session.mode === 'edit' && props.session.detail
        ? { schedule: props.session.detail.task.schedule, timezone: props.session.detail.timezone }
        : null,
      Date.now(),
    );
    if (!built.schedule) {
      previewRuns.set([]);
      previewError.set('');
      previewLoading.set(false);
      return;
    }
    const schedule = built.schedule;
    const timezone = d.timezone.trim();
    const gen = ++previewGen;
    previewLoading.set(true);
    previewTimer = setTimeout(() => {
      void (async () => {
        try {
          const result = await host.query('agent', 'schedules', {
            kind: 'preview_schedule',
            schedule,
            timezone,
            count: kind === 'once' ? 1 : 3,
          });
          if (!alive || gen !== previewGen) return;
          if (result.kind === 'schedule_preview') {
            previewRuns.set(result.nextFires);
            previewError.set('');
          }
        } catch (reason) {
          if (!alive || gen !== previewGen) return;
          previewRuns.set([]);
          previewError.set(renderText(errorText(reason, 'Invalid schedule')));
        } finally {
          if (alive && gen === previewGen) previewLoading.set(false);
        }
      })();
    }, 220);
  });

  const submit = async () => {
    if (props.pending()) return;
    submitted.set(true);
    const d = draft();
    const checked = validateDraft(d);
    fieldErrors.set(checked.errors);
    if (!checked.input) return;
    const change: AgentScheduleChange =
      props.session.mode === 'edit' && props.session.detail
        ? {
            kind: 'update',
            taskId: props.session.detail.task.id,
            revision: props.session.detail.revision,
            input: checked.input,
          }
        : { kind: 'create', input: checked.input };
    await props.onSave(change);
  };

  const applyOncePreset = (ms: number) => {
    const tz = isValidTimeZone(draft().timezone)
      ? draft().timezone
      : isValidTimeZone(localTz)
        ? localTz
        : 'UTC';
    const clock = msToWallClock(ms, tz) ?? msToWallClock(ms, 'UTC')!;
    patch({
      ...(tz !== draft().timezone ? { timezone: tz } : {}),
      onceDate: formatDateValue(clock),
      onceTime: formatTimeValue(clock),
    });
  };

  const tomorrowNine = () => {
    const tz = isValidTimeZone(draft().timezone)
      ? draft().timezone
      : isValidTimeZone(localTz)
        ? localTz
        : 'UTC';
    const nowClock =
      msToWallClock(Date.now() + 86_400_000, tz) ?? msToWallClock(Date.now() + 86_400_000, 'UTC')!;
    return {
      date: formatDateValue(nowClock),
      time: '09:00',
      timezone: tz,
    };
  };

  const editorScriptKey = () =>
    scriptTestKey(
      draft().sessionId,
      draft().scriptSource,
      props.session.mode === 'edit' ? props.session.detail?.task.id : null,
    );
  const editorScriptTest = (): ScriptTestState => {
    const current = props.scriptTest();
    return current.kind !== 'idle' && current.key === editorScriptKey()
      ? current
      : { kind: 'idle' };
  };

  const errText = (key: keyof DraftErrors) => {
    const code = fieldErrors()[key];
    return code ? tr(code) : undefined;
  };

  const isExecutor = () => selectedSession()?.backend?.kind === 'executor';
  const tzUnsupported = () => !isValidTimeZone(draft().timezone);
  const localTimeReadOnly = () => props.pending() || tzUnsupported();
  const handleTimeZoneChange = (timezone: string) => {
    props.onDraftChange(
      applyDraftTimeZoneChange(
        draft(),
        timezone,
        props.session.detail,
        props.session.mode,
        Date.now(),
      ),
    );
  };

  return (
    <View
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{ flex: 1, minHeight: 0 }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 12,
          paddingHorizontal: 20,
          paddingVertical: 14,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
        }}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.title,
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().colors.text,
          }}
        >
          {tr(
            props.room
              ? props.session.mode === 'edit'
                ? 'Edit scheduled message'
                : 'New scheduled message'
              : props.session.mode === 'edit'
                ? 'Edit automation'
                : 'New automation',
          )}
        </Text>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
          <ActionButton
            label={tr('Cancel')}
            tone="quiet"
            disabled={props.pending()}
            onPress={props.onCancel}
          />
          <ActionButton
            label={tr('Save')}
            tone="primary"
            disabled={props.pending()}
            onPress={() => void submit()}
          />
        </View>
      </View>

      <Scroll
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{
          padding: 20,
          gap: 20,
          maxWidth: 680,
          width: '100%',
        }}
      >
        <If when={props.conflict()}>
          <View
            style={{
              padding: 12,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.danger,
                flex: 1,
              }}
            >
              {tr('Automation changed. Reopen it to edit the latest version.')}
            </Text>
            <ActionButton
              label={tr('Reload latest')}
              icon="refresh"
              onPress={props.onReloadConflict}
            />
          </View>
        </If>

        <If when={!props.conflict() && props.saveError()}>
          <View
            style={{
              padding: 10,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.danger,
                userSelect: 'text',
              }}
            >
              {props.saveError()}
            </Text>
          </View>
        </If>

        {/* Section 1: What to run */}
        <View style={{ gap: 14 }}>
          <FieldLabel
            label={tr(props.room ? 'Message to post in this Room' : 'Automation message')}
            error={errText('intentBody')}
          >
            <Input
              accessibilityLabel={tr(
                props.room ? 'Message to post in this Room' : 'Automation message',
              )}
              autoFocus
              multiline
              submitBehavior="newline"
              value={draft().intentBody}
              placeholder={tr(
                props.room
                  ? 'Write the message to post in this Room'
                  : 'What should the agent do when this triggers?',
              )}
              onChange={({ value }) => patch({ intentBody: value })}
              autoCapitalize="none"
              autoCorrect={false}
              style={{
                ...fieldInputStyle(Boolean(errText('intentBody'))),
                height: undefined,
                minHeight: theme().terminal ? 64 : 104,
                maxHeight: 240,
                paddingVertical: 8,
              }}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </FieldLabel>

          <If when={Boolean(props.room)}>
            <FieldLabel
              label={tr('Mention members')}
              hint={tr('Mentioned members follow normal Room delivery and wake rules.')}
            >
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <If
                  when={roomMentionOptions().length > 0}
                  else={
                    <Text
                      style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                    >
                      {tr('No members to mention')}
                    </Text>
                  }
                >
                  <Each of={roomMentionOptions()} key={(option) => option.id}>
                    {(option) => (
                      <QuickChip
                        label={'@' + option().label}
                        active={roomMentionIds().has(option().id)}
                        disabled={props.pending()}
                        onPress={() => toggleRoomMention(option().id)}
                      />
                    )}
                  </Each>
                </If>
              </View>
            </FieldLabel>
          </If>

          <FieldLabel
            label={tr(props.room ? 'Scheduled message name' : 'Automation name')}
            hint={
              !draft().title.trim() && draft().intentBody.trim()
                ? tr('Will default to: {title}', {
                    title: deriveAutomationTitle(
                      '',
                      props.room ? formatRoomPreviewText(draft().intentBody) : draft().intentBody,
                    ),
                  })
                : undefined
            }
          >
            <Input
              accessibilityLabel={tr(props.room ? 'Scheduled message name' : 'Automation name')}
              value={draft().title}
              placeholder={tr(
                props.room
                  ? 'Defaults to the message preview'
                  : 'Optional — defaults to the first line of the message',
              )}
              onChange={({ value }) => patch({ title: value })}
              autoCapitalize="none"
              autoCorrect={false}
              style={fieldInputStyle()}
              focusStyle={{ borderColor: theme().colors.accent }}
            />
          </FieldLabel>
        </View>

        {/* Section 2: Where to deliver */}
        <If when={!props.room}>
          <View
            style={{
              gap: 14,
              paddingTop: 16,
              borderTopWidth: theme().geometry.lineWidth,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            <SessionPicker
              value={draft().sessionId}
              sessions={props.sessions}
              hasMore={props.hasMoreSessions}
              loadingMore={props.loadingSessions}
              autoLoadPaused={props.sessionAutoLoadPaused}
              loadError={props.sessionLoadError}
              loadMore={props.loadMoreSessions}
              retryLoad={props.retrySessions}
              onOpen={props.onOpenSessions}
              error={errText('sessionId')}
              disabled={props.pending()}
              change={(sessionId) => patch({ sessionId })}
            />

            <If when={!isExecutor()}>
              <FieldLabel
                label={tr('Automation delivery')}
                hint={
                  draft().deliveryMode === 'new_session'
                    ? tr(
                        'Starts a fresh conversation using the selected conversation’s workspace and model.',
                      )
                    : undefined
                }
              >
                <SegmentedBar<DeliveryMode>
                  value={draft().deliveryMode}
                  disabled={props.pending()}
                  options={[
                    { value: 'same_session', label: tr('Run in target conversation') },
                    { value: 'new_session', label: tr('Start a new conversation') },
                  ]}
                  change={(deliveryMode) => patch({ deliveryMode })}
                />
              </FieldLabel>

              <If when={draft().deliveryMode === 'same_session'}>
                <FieldLabel label={tr('When conversation is busy')}>
                  <SegmentedBar<AutomationDelivery>
                    value={draft().busyBehavior}
                    disabled={props.pending()}
                    options={[
                      { value: 'steering', label: tr('Steer current turn') },
                      { value: 'followup', label: tr('Wait for the next turn') },
                    ]}
                    change={(busyBehavior) => patch({ busyBehavior })}
                  />
                </FieldLabel>
              </If>
            </If>
          </View>
        </If>

        {/* Section 3: When to trigger */}
        <View
          style={{
            gap: 14,
            paddingTop: 16,
            borderTopWidth: theme().geometry.lineWidth,
            borderTopColor: theme().colors.lineSoft,
          }}
        >
          <FieldLabel label={tr('Trigger type')}>
            <SegmentedBar<TriggerKind>
              value={draft().triggerKind}
              disabled={props.pending()}
              options={[
                { value: 'repeat', label: tr('Repeating') },
                { value: 'once', label: tr('Once at a specific time') },
                { value: 'cron', label: tr('Cron schedule') },
                { value: 'script', label: tr('Script condition') },
              ]}
              change={(triggerKind) => patch({ triggerKind })}
            />
          </FieldLabel>

          <If when={draft().triggerKind === 'once'}>
            <View style={{ gap: 10 }}>
              <View style={{ flexDirection: 'row', gap: 10, flexWrap: 'wrap' }}>
                <View style={{ flex: 1, minWidth: 160 }}>
                  <FieldLabel label={tr('Date')} error={errText('onceDate')}>
                    <Input
                      accessibilityLabel={tr('Date')}
                      value={draft().onceDate}
                      placeholder="2026-12-04"
                      readonly={localTimeReadOnly()}
                      onChange={({ value }) => {
                        if (!localTimeReadOnly()) patch({ onceDate: value });
                      }}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={fieldInputStyle(Boolean(errText('onceDate')), true)}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                  </FieldLabel>
                </View>
                <View style={{ width: 120 }}>
                  <FieldLabel label={tr('Time')} error={errText('onceTime')}>
                    <Input
                      accessibilityLabel={tr('Time')}
                      value={draft().onceTime}
                      placeholder="09:00"
                      readonly={localTimeReadOnly()}
                      onChange={({ value }) => {
                        if (!localTimeReadOnly()) patch({ onceTime: value });
                      }}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={fieldInputStyle(Boolean(errText('onceTime')), true)}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                  </FieldLabel>
                </View>
              </View>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <QuickChip
                  label={tr('In 30 minutes')}
                  disabled={localTimeReadOnly()}
                  onPress={() => applyOncePreset(Date.now() + 30 * 60_000)}
                />
                <QuickChip
                  label={tr('In 1 hour')}
                  disabled={localTimeReadOnly()}
                  onPress={() => applyOncePreset(Date.now() + 60 * 60_000)}
                />
                <QuickChip
                  label={tr('Tomorrow 09:00')}
                  disabled={localTimeReadOnly()}
                  onPress={() => {
                    const next = tomorrowNine();
                    patch({
                      ...(next.timezone !== draft().timezone ? { timezone: next.timezone } : {}),
                      onceDate: next.date,
                      onceTime: next.time,
                    });
                  }}
                />
              </View>
            </View>
          </If>

          <If when={draft().triggerKind === 'repeat'}>
            <View style={{ gap: 12 }}>
              <FieldLabel label={tr('Schedule frequency')}>
                <SegmentedBar<RepeatKind>
                  value={draft().repeatKind}
                  disabled={props.pending()}
                  options={[
                    { value: 'daily', label: tr('Daily at a local time') },
                    { value: 'weekly', label: tr('Weekly at a local time') },
                    { value: 'monthly', label: tr('Monthly at a local time') },
                    { value: 'interval', label: tr('Repeating interval') },
                  ]}
                  change={(repeatKind) => patch({ repeatKind })}
                />
              </FieldLabel>

              <If when={draft().repeatKind === 'weekly'}>
                <FieldLabel label={tr('Day of week')}>
                  <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                    <Each of={[1, 2, 3, 4, 5, 6, 7]} key={(day) => day}>
                      {(day) => (
                        <QuickChip
                          label={tr(WEEKDAY_KEYS[day() - 1])}
                          active={draft().repeatWeekday === day()}
                          disabled={localTimeReadOnly()}
                          onPress={() => patch({ repeatWeekday: day() })}
                        />
                      )}
                    </Each>
                  </View>
                </FieldLabel>
              </If>

              <If when={draft().repeatKind === 'monthly'}>
                <FieldLabel label={tr('Day of month')} error={errText('repeatDayOfMonth')}>
                  <View
                    style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}
                  >
                    <Input
                      value={draft().repeatDayOfMonth > 0 ? String(draft().repeatDayOfMonth) : ''}
                      placeholder="1"
                      readonly={localTimeReadOnly()}
                      onChange={({ value }) => {
                        if (localTimeReadOnly()) return;
                        const n = Number(value.trim());
                        patch({ repeatDayOfMonth: Number.isFinite(n) ? Math.trunc(n) : 0 });
                      }}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        ...fieldInputStyle(Boolean(errText('repeatDayOfMonth')), true),
                        width: 84,
                      }}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                    <QuickChip
                      label={tr('Day 1')}
                      active={draft().repeatDayOfMonth === 1}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatDayOfMonth: 1 })}
                    />
                    <QuickChip
                      label={tr('Day 15')}
                      active={draft().repeatDayOfMonth === 15}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatDayOfMonth: 15 })}
                    />
                    <QuickChip
                      label={tr('Last day (31)')}
                      active={draft().repeatDayOfMonth === 31}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatDayOfMonth: 31 })}
                    />
                  </View>
                </FieldLabel>
              </If>

              <If when={draft().repeatKind !== 'interval'}>
                <FieldLabel label={tr('Time')} error={errText('repeatTime')}>
                  <View
                    style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}
                  >
                    <Input
                      accessibilityLabel={tr('Time')}
                      value={draft().repeatTime}
                      placeholder="09:00"
                      readonly={localTimeReadOnly()}
                      onChange={({ value }) => {
                        if (!localTimeReadOnly()) patch({ repeatTime: value });
                      }}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={{
                        ...fieldInputStyle(Boolean(errText('repeatTime')), true),
                        width: 110,
                      }}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                    <QuickChip
                      label="09:00"
                      active={draft().repeatTime === '09:00'}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatTime: '09:00' })}
                    />
                    <QuickChip
                      label="12:00"
                      active={draft().repeatTime === '12:00'}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatTime: '12:00' })}
                    />
                    <QuickChip
                      label="18:00"
                      active={draft().repeatTime === '18:00'}
                      disabled={localTimeReadOnly()}
                      onPress={() => patch({ repeatTime: '18:00' })}
                    />
                  </View>
                </FieldLabel>
              </If>

              <If when={draft().repeatKind === 'interval'}>
                <FieldLabel label={tr('Repeat every')} error={errText('intervalAmount')}>
                  <View style={{ gap: 8 }}>
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                        flexWrap: 'wrap',
                      }}
                    >
                      <Input
                        value={draft().intervalAmount}
                        placeholder="30"
                        onChange={({ value }) => patch({ intervalAmount: value })}
                        autoCapitalize="none"
                        autoCorrect={false}
                        style={{
                          ...fieldInputStyle(Boolean(errText('intervalAmount')), true),
                          width: 96,
                        }}
                        focusStyle={{ borderColor: theme().colors.accent }}
                      />
                      <SegmentedBar<IntervalUnit>
                        value={draft().intervalUnit}
                        disabled={props.pending()}
                        options={[
                          { value: 'minutes', label: tr('Unit minutes') },
                          { value: 'hours', label: tr('Unit hours') },
                          { value: 'days', label: tr('Unit days') },
                          { value: 'seconds', label: tr('Unit seconds') },
                        ]}
                        change={(intervalUnit) => patch({ intervalUnit })}
                      />
                    </View>
                    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                      <QuickChip
                        label={formatIntervalText(15 * 60)}
                        onPress={() => patch({ intervalAmount: '15', intervalUnit: 'minutes' })}
                      />
                      <QuickChip
                        label={formatIntervalText(3600)}
                        onPress={() => patch({ intervalAmount: '1', intervalUnit: 'hours' })}
                      />
                      <QuickChip
                        label={formatIntervalText(6 * 3600)}
                        onPress={() => patch({ intervalAmount: '6', intervalUnit: 'hours' })}
                      />
                    </View>
                  </View>
                </FieldLabel>
              </If>
            </View>
          </If>

          <If when={draft().triggerKind === 'cron'}>
            <FieldLabel label={tr('Cron expression')} error={errText('cronExpression')}>
              <View style={{ gap: 8 }}>
                <Input
                  accessibilityLabel={tr('Cron expression')}
                  value={draft().cronExpression}
                  placeholder="0 9 * * 1-5"
                  onChange={({ value }) => patch({ cronExpression: value })}
                  autoCapitalize="none"
                  autoCorrect={false}
                  style={fieldInputStyle(
                    Boolean(errText('cronExpression') || previewError()),
                    true,
                  )}
                  focusStyle={{ borderColor: theme().colors.accent }}
                />
                <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                  <Each of={CRON_PRESETS} key={(preset) => preset[0]}>
                    {(preset) => (
                      <QuickChip
                        label={tr(preset()[1])}
                        active={draft().cronExpression.trim() === preset()[0]}
                        onPress={() => patch({ cronExpression: preset()[0] })}
                      />
                    )}
                  </Each>
                </View>
              </View>
            </FieldLabel>
          </If>

          <If when={draft().triggerKind !== 'script'}>
            <If when={previewError()}>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}>
                {previewError()}
              </Text>
            </If>
            <If when={!previewError() && previewRuns().length > 0}>
              <View
                style={{
                  paddingHorizontal: 10,
                  paddingVertical: 8,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  backgroundColor: theme().colors.surface,
                  gap: 3,
                }}
              >
                <Text
                  style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                >
                  {tr(previewRuns().length === 1 ? 'Upcoming run' : 'Upcoming runs')}
                </Text>
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
                  {previewRuns()
                    .map((at) => formatDateTime(at, draft().timezone))
                    .join(' · ')}
                </Text>
              </View>
            </If>
            <If when={previewLoading() && previewRuns().length === 0 && !previewError()}>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
                {tr('Checking schedule…')}
              </Text>
            </If>
          </If>

          <If when={draft().triggerKind === 'script'}>
            <View style={{ gap: 12 }}>
              <FieldLabel
                label={tr('Script condition')}
                hint={tr('Script check guidance')}
                error={errText('scriptSource')}
              >
                <Input
                  accessibilityLabel={tr('Script condition')}
                  multiline
                  submitBehavior="newline"
                  value={draft().scriptSource}
                  placeholder="const f = await tools.Read({ path: 'status.txt' }); return f.kind === 'completed' && f.value.content.trim() === 'ready';"
                  onChange={({ value }) => patch({ scriptSource: value })}
                  autoCapitalize="none"
                  autoCorrect={false}
                  style={{
                    ...fieldInputStyle(Boolean(errText('scriptSource')), true),
                    height: undefined,
                    minHeight: theme().terminal ? 84 : 136,
                    maxHeight: 280,
                    paddingVertical: 8,
                  }}
                  focusStyle={{ borderColor: theme().colors.accent }}
                />
              </FieldLabel>

              <FieldLabel label={tr('Check every')} error={errText('scriptIntervalAmount')}>
                <View
                  style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}
                >
                  <Input
                    value={draft().scriptIntervalAmount}
                    placeholder="1"
                    onChange={({ value }) => patch({ scriptIntervalAmount: value })}
                    autoCapitalize="none"
                    autoCorrect={false}
                    style={{
                      ...fieldInputStyle(Boolean(errText('scriptIntervalAmount')), true),
                      width: 96,
                    }}
                    focusStyle={{ borderColor: theme().colors.accent }}
                  />
                  <SegmentedBar<IntervalUnit>
                    value={draft().scriptIntervalUnit}
                    disabled={props.pending()}
                    options={[
                      { value: 'seconds', label: tr('Unit seconds') },
                      { value: 'minutes', label: tr('Unit minutes') },
                      { value: 'hours', label: tr('Unit hours') },
                    ]}
                    change={(scriptIntervalUnit) => patch({ scriptIntervalUnit })}
                  />
                </View>
              </FieldLabel>

              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <ActionButton
                  label={tr('Test script')}
                  icon="play"
                  disabled={
                    props.pending() ||
                    editorScriptTest().kind === 'running' ||
                    !draft().sessionId ||
                    !draft().scriptSource.trim()
                  }
                  onPress={() => {
                    const sid = draft().sessionId;
                    if (sid) {
                      void props.onTestScript(
                        sid,
                        draft().scriptSource,
                        props.session.mode === 'edit' ? props.session.detail?.task.id : null,
                      );
                    }
                  }}
                />
              </View>
              <ScriptTestOutput state={editorScriptTest} />
            </View>
          </If>
        </View>

        {/* Section 4: Advanced settings (collapsed by default) */}
        <View
          style={{
            gap: 12,
            paddingTop: 12,
            borderTopWidth: theme().geometry.lineWidth,
            borderTopColor: theme().colors.lineSoft,
          }}
        >
          <Button
            emphasis="quiet"
            surface="panel"
            accessibilityLabel={tr('Advanced settings')}
            onPress={() => advancedOpen.set(!advancedOpen())}
            style={{
              minHeight: 24,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'flex-start',
              gap: 6,
              alignSelf: 'flex-start',
              paddingHorizontal: 4,
              paddingVertical: 4,
            }}
          >
            <Icon
              name={advancedOpen() ? 'down' : 'right'}
              color={panelText().secondary}
              size={14}
            />
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: panelText().secondary,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('Advanced settings')}
            </Text>
          </Button>

          <If when={advancedOpen()}>
            <View style={{ gap: 14, paddingLeft: 2 }}>
              <TimeZonePicker
                value={draft().timezone}
                localTz={localTz}
                error={errText('timezone')}
                disabled={props.pending()}
                change={handleTimeZoneChange}
              />

              <If when={draft().triggerKind === 'repeat' && draft().repeatKind === 'interval'}>
                <FieldLabel label={tr('Interval cadence')}>
                  <SegmentedBar<IntervalCadence>
                    value={draft().intervalCadence}
                    disabled={props.pending()}
                    options={[
                      { value: 'fixed', label: tr('Fixed schedule') },
                      { value: 'after_completion', label: tr('After completion') },
                    ]}
                    change={(intervalCadence) => patch({ intervalCadence })}
                  />
                </FieldLabel>
              </If>

              <FieldLabel label={tr('When a run is missed')}>
                <SegmentedBar<Misfire>
                  value={draft().misfire}
                  disabled={props.pending()}
                  options={[
                    { value: 'skip', label: tr('Skip missed runs') },
                    { value: 'latest', label: tr('Run latest once') },
                  ]}
                  change={(misfire) => patch({ misfire })}
                />
              </FieldLabel>

              <View style={{ flexDirection: 'row', gap: 12, flexWrap: 'wrap' }}>
                <View style={{ width: 150 }}>
                  <FieldLabel label={tr('Maximum runs')} error={errText('maxFires')}>
                    <Input
                      value={draft().maxFires}
                      placeholder={tr('Unlimited')}
                      onChange={({ value }) => patch({ maxFires: value })}
                      autoCapitalize="none"
                      autoCorrect={false}
                      style={fieldInputStyle(Boolean(errText('maxFires')), true)}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                  </FieldLabel>
                </View>
                <View style={{ flex: 1, minWidth: 160 }}>
                  <FieldLabel label={tr('Expires on')} error={errText('expiresDate')}>
                    <View style={{ flexDirection: 'row', gap: 8 }}>
                      <Input
                        value={draft().expiresDate}
                        placeholder="YYYY-MM-DD"
                        readonly={localTimeReadOnly()}
                        onChange={({ value }) => {
                          if (!localTimeReadOnly()) patch({ expiresDate: value });
                        }}
                        autoCapitalize="none"
                        autoCorrect={false}
                        style={{
                          ...fieldInputStyle(Boolean(errText('expiresDate')), true),
                          flex: 1,
                        }}
                        focusStyle={{ borderColor: theme().colors.accent }}
                      />
                      <If when={draft().expiresDate.trim()}>
                        <Input
                          value={draft().expiresTime}
                          placeholder="23:59"
                          readonly={localTimeReadOnly()}
                          onChange={({ value }) => {
                            if (!localTimeReadOnly()) patch({ expiresTime: value });
                          }}
                          autoCapitalize="none"
                          autoCorrect={false}
                          style={{
                            ...fieldInputStyle(Boolean(errText('expiresDate')), true),
                            width: 88,
                          }}
                          focusStyle={{ borderColor: theme().colors.accent }}
                        />
                      </If>
                    </View>
                  </FieldLabel>
                </View>
              </View>
            </View>
          </If>
        </View>
      </Scroll>
    </View>
  );
}

function MetaRow(props: { label: string; value: JSX.Element }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'flex-start',
        gap: 12,
      }}
    >
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          color: theme().colors.muted,
          width: 84,
          flexShrink: 0,
          paddingTop: 1,
        }}
      >
        {props.label}
      </Text>
      <View style={{ flex: 1, minWidth: 0 }}>{props.value}</View>
    </View>
  );
}

function AutomationDetailPane(props: {
  summary(): AgentScheduledSummary;
  detail(): AgentScheduledDetail | null;
  loadingDetail(): boolean;
  pending(): boolean;
  actionError(): string;
  scriptTest(): ScriptTestState;
  onToggle(): void;
  onTriggerNow(): void;
  onEdit(): void;
  onDuplicate(): void;
  onDelete(): void;
  onClearHistory(): void;
  onOpenConversation(sessionId: string): void;
  onTestScript(sessionId: string, source: string, taskId: string): void;
}) {
  const theme = () => useResolvedTheme();
  const localTz = localTimeZone();
  const confirmDelete = signal(false);
  const summary = props.summary;
  let lastId = summary().id;
  effect(() => {
    const id = summary().id;
    if (id !== lastId) {
      lastId = id;
      confirmDelete.set(false);
    }
  });

  const finished = () => isFinishedStatus(summary().status);
  const task = () => props.detail()?.task;
  const runs = () => task()?.runs ?? [];
  const deliveryCaption = () => {
    const effect = task()?.effect;
    if (!effect) {
      return summary().startsNewSession
        ? tr('Start a new conversation')
        : tr('Run in target conversation');
    }
    if (effect.kind === 'agent_run') return tr('Start a new conversation');
    if (effect.kind === 'executor_session') return tr('Run in target conversation');
    if (effect.kind === 'session') {
      return `${tr('Run in target conversation')} · ${tr(
        effect.delivery === 'followup' ? 'Wait for the next turn' : 'Steer current turn',
      )}`;
    }
    return tr('Run in target conversation');
  };

  const translatedError = () => {
    const raw = summary().lastError;
    if (!raw) return '';
    return renderText(errorText(new Error(raw), 'Automation failed'));
  };

  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <View
        style={{
          paddingHorizontal: 20,
          paddingVertical: 14,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
          gap: 10,
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <View
            style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 8 }}
          >
            <StatusDot
              status={summary().status}
              hasError={Boolean(summary().lastError)}
              pending={Boolean(summary().pendingFire)}
            />
            <Text
              style={[
                {
                  fontSize: FONT_SIZES.title,
                  fontWeight: FONT_WEIGHTS.semibold,
                  color: theme().colors.text,
                  flexShrink: 1,
                  minWidth: 0,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {summary().title}
            </Text>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.muted,
                flexShrink: 0,
              }}
            >
              {summary().pendingFire
                ? tr('Automation is delivering a message')
                : tr(statusLabelKey(summary().status))}
            </Text>
          </View>
          <If when={!finished()}>
            <SettingsSwitchControl
              accessibilityLabel={tr(
                summary().status === 'paused' ? 'Resume automation' : 'Pause automation',
              )}
              checked={summary().status === 'active'}
              disabled={props.pending()}
              onChange={props.onToggle}
            />
          </If>
        </View>

        <If
          when={confirmDelete()}
          else={
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6 }}>
              <If when={summary().status === 'active'}>
                <ActionButton
                  label={tr('Run now')}
                  icon="play"
                  disabled={
                    props.pending() || Boolean(summary().pendingFire) || !summary().approved
                  }
                  onPress={props.onTriggerNow}
                />
              </If>
              <If
                when={!finished()}
                else={
                  <ActionButton
                    label={tr('New from this')}
                    icon="copy"
                    disabled={props.pending()}
                    onPress={props.onDuplicate}
                  />
                }
              >
                <ActionButton
                  label={tr('Edit')}
                  icon="edit"
                  disabled={props.pending() || Boolean(summary().pendingFire)}
                  onPress={props.onEdit}
                />
              </If>
              <ActionButton
                label={tr('Open automation conversation')}
                icon="arrow"
                tone="quiet"
                onPress={() => props.onOpenConversation(summary().sessionId)}
              />
              <View style={{ flex: 1 }} />
              <ActionButton
                label={tr('Delete')}
                icon="trash"
                tone="danger"
                disabled={props.pending()}
                onPress={() => confirmDelete.set(true)}
              />
            </View>
          }
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
              padding: 8,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
            }}
          >
            <Text
              style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text, flex: 1 }}
            >
              {tr('Delete “{title}”?', { title: summary().title })}
            </Text>
            <View style={{ flexDirection: 'row', gap: 6 }}>
              <ActionButton
                label={tr('Cancel')}
                tone="quiet"
                disabled={props.pending()}
                onPress={() => confirmDelete.set(false)}
              />
              <ActionButton
                label={tr('Delete')}
                tone="danger"
                primaryDanger
                disabled={props.pending()}
                onPress={() => {
                  confirmDelete.set(false);
                  props.onDelete();
                }}
              />
            </View>
          </View>
        </If>
      </View>

      <Scroll
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{ padding: 20, gap: 18, maxWidth: 720, width: '100%' }}
      >
        <If when={props.actionError()}>
          <View
            style={{
              padding: 10,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.danger,
                userSelect: 'text',
              }}
            >
              {props.actionError()}
            </Text>
          </View>
        </If>

        <If when={summary().lastError}>
          <View
            style={{
              padding: 12,
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.danger,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.danger,
                flex: 1,
                userSelect: 'text',
              }}
            >
              {translatedError()}
            </Text>
            <If when={!finished()}>
              <ActionButton
                label={tr('Edit')}
                icon="edit"
                disabled={props.pending() || Boolean(summary().pendingFire)}
                onPress={props.onEdit}
              />
            </If>
          </View>
        </If>

        {/* Metadata card */}
        <View
          style={{
            padding: 14,
            borderRadius: resolveThemeNominalRadius(theme(), 10),
            backgroundColor: theme().colors.surface,
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.lineSoft,
            gap: 10,
          }}
        >
          <MetaRow
            label={tr('Trigger type')}
            value={
              <View style={{ gap: 2 }}>
                <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                  {formatScheduleCaption(summary().schedule, summary().timezone, localTz)}
                </Text>
                <If when={summary().status === 'active' && summary().nextFireAt != null}>
                  <Text
                    style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                  >
                    {tr(
                      summary().script
                        ? 'Automation next check: {time}'
                        : 'Automation next run: {time}',
                      { time: formatDateTime(summary().nextFireAt!) },
                    )}
                  </Text>
                </If>
              </View>
            }
          />
          <MetaRow
            label={tr('Target conversation')}
            value={
              <View
                style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}
              >
                <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                  {summary().sessionTitle || summary().sessionId}
                </Text>
                <RoomHomeLabel title={() => summary().homeRoomTitle} />
                <If when={summary().workspacePath}>
                  <Text
                    style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                  >
                    · {workspaceLabel(summary().workspacePath)}
                  </Text>
                </If>
              </View>
            }
          />
          <MetaRow
            label={tr('Automation delivery')}
            value={
              <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                {deliveryCaption()}
              </Text>
            }
          />
          <If when={summary().fireCount > 0 || task()?.maxFires != null}>
            <MetaRow
              label={tr('Runs')}
              value={
                <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                  {task()?.maxFires != null
                    ? `${summary().fireCount} / ${task()!.maxFires}`
                    : String(summary().fireCount)}{' '}
                </Text>
              }
            />
          </If>
          <If when={task()?.expiresAt != null}>
            <MetaRow
              label={tr('Expires on')}
              value={
                <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                  {formatDateTime(task()!.expiresAt!, summary().timezone)}
                </Text>
              }
            />
          </If>
          <If when={props.detail()?.misfire === 'latest'}>
            <MetaRow
              label={tr('When a run is missed')}
              value={
                <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
                  {tr('Run latest once')}
                </Text>
              }
            />
          </If>
        </View>

        <If when={props.loadingDetail() && !task()}>
          <LoadingIndicator label={tr('Loading…')} color={theme().colors.muted} />
        </If>

        <If when={task()}>
          {(current) => (
            <>
              {/* Message */}
              <View style={{ gap: 6 }}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.secondary,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: theme().colors.secondary,
                  }}
                >
                  {tr('Automation message')}
                </Text>
                <View
                  style={{
                    padding: 12,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor: theme().colors.surface,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                  }}
                >
                  <Text
                    style={{
                      ...resolveReadingTextStyle(theme()),
                      color: theme().colors.text,
                      userSelect: 'text',
                    }}
                  >
                    {current().intent.body}
                  </Text>
                </View>
              </View>

              {/* Script source & test runner */}
              <If when={current().schedule.kind === 'script'}>
                <View style={{ gap: 8 }}>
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
                        fontSize: FONT_SIZES.secondary,
                        fontWeight: FONT_WEIGHTS.medium,
                        color: theme().colors.secondary,
                      }}
                    >
                      {tr('Script condition')}
                    </Text>
                    <ActionButton
                      label={tr('Test script')}
                      icon="play"
                      tone="quiet"
                      disabled={
                        props.pending() ||
                        (() => {
                          const sched = current().schedule;
                          if (sched.kind !== 'script') return false;
                          const s = props.scriptTest();
                          return (
                            s.kind === 'running' &&
                            s.key === scriptTestKey(summary().sessionId, sched.source, current().id)
                          );
                        })()
                      }
                      onPress={() => {
                        const sched = current().schedule;
                        if (sched.kind === 'script') {
                          props.onTestScript(summary().sessionId, sched.source, current().id);
                        }
                      }}
                    />
                  </View>
                  <View
                    style={{
                      padding: 12,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: theme().colors.surface,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Text
                      style={{
                        ...resolveCodeTextStyle(theme()),
                        fontSize: FONT_SIZES.caption,
                        color: theme().colors.text,
                        userSelect: 'text',
                      }}
                    >
                      {(() => {
                        const sched = current().schedule;
                        return sched.kind === 'script' ? sched.source : '';
                      })()}
                    </Text>
                  </View>
                  <ScriptTestOutput
                    state={() => {
                      const sched = current().schedule;
                      if (sched.kind !== 'script') return { kind: 'idle' };
                      const s = props.scriptTest();
                      return s.kind !== 'idle' &&
                        s.key === scriptTestKey(summary().sessionId, sched.source, current().id)
                        ? s
                        : { kind: 'idle' };
                    }}
                  />
                </View>
              </If>

              {/* Run history */}
              <View style={{ gap: 8 }}>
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
                      fontSize: FONT_SIZES.secondary,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                    }}
                  >
                    {runs().length > 0
                      ? tr('Recent runs ({count})', { count: runs().length })
                      : tr('Recent runs')}
                  </Text>
                  <If when={runs().length > 0}>
                    <ActionButton
                      label={tr('Clear history')}
                      tone="quiet"
                      disabled={props.pending()}
                      onPress={props.onClearHistory}
                    />
                  </If>
                </View>

                <If
                  when={runs().length > 0}
                  else={
                    <Text
                      style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                    >
                      {tr('No runs recorded yet')}
                    </Text>
                  }
                >
                  <View
                    style={{
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                      backgroundColor: theme().colors.surface,
                      overflow: 'hidden',
                    }}
                  >
                    <Each of={runs()} key={(run) => run.id}>
                      {(run, index) => {
                        const icon = () => outcomeIcon(theme(), run().outcome);
                        return (
                          <View
                            style={{
                              paddingHorizontal: 12,
                              paddingVertical: 10,
                              gap: 4,
                              borderTopWidth: index() > 0 ? theme().geometry.lineWidth : 0,
                              borderTopColor: theme().colors.lineSoft,
                            }}
                          >
                            <View
                              style={{
                                flexDirection: 'row',
                                alignItems: 'center',
                                justifyContent: 'space-between',
                                gap: 8,
                              }}
                            >
                              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                                <Icon name={icon().name} color={icon().color} size={14} />
                                <Text
                                  style={{
                                    ...resolveSecondaryTextStyle(theme()),
                                    color:
                                      run().outcome === 'failed'
                                        ? theme().colors.danger
                                        : theme().colors.text,
                                    fontWeight: FONT_WEIGHTS.medium,
                                  }}
                                >
                                  {tr(outcomeLabelKey(run().outcome))}
                                </Text>
                                <Text
                                  style={{
                                    ...resolveSecondaryTextStyle(theme()),
                                    color: theme().colors.muted,
                                  }}
                                >
                                  {formatDateTime(run().at)}
                                </Text>
                              </View>
                              <If when={run().sessionId}>
                                <ActionButton
                                  label={tr('Open automation conversation')}
                                  icon="arrow"
                                  tone="quiet"
                                  onPress={() => props.onOpenConversation(run().sessionId!)}
                                />
                              </If>
                            </View>
                            <If when={run().message.trim()}>
                              <Text
                                style={{
                                  ...resolveSecondaryTextStyle(theme()),
                                  color:
                                    run().outcome === 'failed'
                                      ? theme().colors.danger
                                      : theme().colors.secondary,
                                  userSelect: 'text',
                                }}
                              >
                                {run().message}
                              </Text>
                            </If>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                </If>
              </View>
            </>
          )}
        </If>
      </Scroll>
    </View>
  );
}

/** Quiet conversation-header badge: shown only when this conversation owns active/paused automations. */
export function SessionAutomationsBadge(props: { sessionId: string; open(): void }) {
  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', { includeSelected: true });
  const host = useHost();
  const activeCount = signal(0);
  const hasError = signal(false);

  effect(() => {
    const sid = props.sessionId;
    activeCount.set(0);
    hasError.set(false);
    let alive = true;
    let subscription: { close(): Promise<void> } | null = null;
    void (async () => {
      let reconnects = 0;
      while (alive) {
        let opened: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchSchedules'>>> | null =
          null;
        let retry = false;
        try {
          opened = await host.subscribe('agent', 'watchSchedules', {
            kind: 'session_count',
            sessionId: sid,
          });
          if (!alive) return;
          subscription = opened;
          for (;;) {
            const msg = await opened.next();
            if (!alive) return;
            if (msg === null) {
              retry = reconnects < 5;
              break;
            }
            reconnects = 0;
            if (msg.kind !== 'session_count') continue;
            activeCount.set(msg.active + msg.paused);
            hasError.set(msg.hasError);
          }
        } catch (reason) {
          if (!alive) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            retry = true;
          } else {
            // Silent in header badge; full view reports transport failures.
            return;
          }
        } finally {
          if (subscription === opened) subscription = null;
          await opened?.close().catch(() => {});
        }
        if (!retry) return;
        const delay = 250 * 2 ** reconnects;
        reconnects += 1;
        await new Promise((resolve) => setTimeout(resolve, delay));
      }
    })();
    cleanup(() => {
      alive = false;
      void subscription?.close();
    });
  });

  return (
    <If when={activeCount() > 0}>
      <Button
        emphasis="quiet"
        surface="panel"
        accessibilityLabel={tr('Automations ({count})', { count: activeCount() })}
        tooltip={tr('Automations ({count})', { count: activeCount() })}
        tooltipPlacement="bottom"
        onPress={props.open}
        style={{
          ...resolveHeaderControlStyle(theme()),
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          paddingHorizontal: 7,
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon
          name="activity"
          color={hasError() ? panelText().danger : panelText().secondary}
          size={14}
        />
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: hasError() ? panelText().danger : panelText().secondary,
            fontWeight: FONT_WEIGHTS.medium,
            fontVariant: ['tabular-nums'],
          }}
        >
          {String(activeCount())}
        </Text>
      </Button>
    </If>
  );
}

export function Automations(props: AutomationsProps) {
  const theme = () => useResolvedTheme();
  const leftColumnBg = () =>
    darkBackground(theme().surfaces.canvas.background) !== theme().dark
      ? theme().surfaces.group.background
      : theme().surfaces.canvas.background;
  const leftColumnText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', {
      includeSelected: true,
      backdrop: leftColumnBg(),
    });
  const host = useHost();
  const localTz = localTimeZone();
  const tasks = signal<AgentScheduledSummary[]>([]);
  const serverCounts = signal<AgentScheduleCounts | null>(null);
  const nextCursor = signal<string | null>(null);
  const listSyncing = signal(false);
  const listIncomplete = signal(false);
  const listLoadMoreError = createText();
  const revision = signal(0);
  const loading = signal(true);
  const pending = signal(false);
  const listError = createText();
  const actionError = createText();
  const saveConflict = signal(false);

  const tab = signal<AutomationTab>('active');
  const search = signal('');
  const selectedId = signal<string | null>(null);
  const detail = signal<AgentScheduledDetail | null>(null);
  const loadingDetail = signal(false);
  const editor = signal<EditorSession | null>(null);
  const editorDraft = signal<EditorDraft | null>(null);
  const pendingDiscard = signal<{ run: () => void; cancel?: () => void } | null>(null);
  // Bind confirmation to the exact sessionFilter scope that displayed the prompt.
  const confirmClearFinished = signal<{ sessionId: string | null } | null>(null);
  const scriptTest = signal<ScriptTestState>({ kind: 'idle' });
  const roomTasks = signal<AgentScheduledSummary[]>([]);
  const roomLoading = signal(true);
  const roomListError = createText();
  const roomReload = signal(0);

  const sessions = signal<AgentSession[]>([]);
  const nextSession = signal<string | null>(null);
  const loadingSessions = signal(false);
  const sessionAutoLoadPaused = signal(false);
  const sessionLoadError = createText();
  const paneWidth = signal(windowSize().width);
  const split = () => !theme().terminal && paneWidth() >= 760;

  let alive = true;
  let detailRequest = 0;
  let loadedDetailId: string | null = null;
  let scriptTestReq = 0;
  let activeScriptTestKey = '';
  let sessionsCatalogLoaded = false;
  let listLoadGen = 0;
  let hasCompleteSnapshot = false;
  let pendingContinuation: {
    rows: AgentScheduledSummary[];
    cursor: string;
    revision: number;
    sessionId: string | null;
  } | null = null;

  const invalidateScriptTest = () => {
    scriptTestReq += 1;
    activeScriptTestKey = '';
    scriptTest.set({ kind: 'idle' });
  };

  cleanup(() => {
    alive = false;
    const pendingPrompt = pendingDiscard();
    if (pendingPrompt) {
      pendingDiscard.set(null);
      pendingPrompt.cancel?.();
    }
    props.registerLeaveGuard?.(null);
  });

  const fetchRemainingPages = async (
    initialRows: AgentScheduledSummary[],
    firstCursor: string,
    expected: number,
    sid: string | null,
    gen: number,
  ) => {
    listSyncing.set(true);
    listIncomplete.set(true);
    listLoadMoreError.set('');
    const merged = new Map(initialRows.map((row) => [row.id, row]));
    let cursor: string | null = firstCursor;
    try {
      while (cursor) {
        const page: AgentSchedules = await host.query('agent', 'schedules', {
          kind: 'list',
          cursor,
          expectedRevision: expected,
          ...(sid ? { sessionId: sid } : {}),
        });
        if (!alive || gen !== listLoadGen) return;
        if (page.kind !== 'page') {
          // Catalog changed mid-pagination; subscription will deliver the fresh revision.
          return;
        }
        for (const row of page.tasks) merged.set(row.id, row);
        if (page.counts !== undefined) serverCounts.set(page.counts ?? null);
        cursor = page.nextCursor ?? null;
        nextCursor.set(cursor);
      }
      if (!alive || gen !== listLoadGen) return;
      pendingContinuation = null;
      tasks.set([...merged.values()]);
      hasCompleteSnapshot = true;
      listIncomplete.set(false);
      listSyncing.set(false);
      listLoadMoreError.set('');
    } catch (reason) {
      if (!alive || gen !== listLoadGen) return;
      pendingContinuation = cursor
        ? { rows: [...merged.values()], cursor, revision: expected, sessionId: sid }
        : null;
      // Keep an earlier complete snapshot intact on refresh errors so a selected page-2 detail
      // stays mounted, but on initial load keep showing every page fetched so far.
      if (!hasCompleteSnapshot) {
        tasks.set([...merged.values()]);
      }
      listSyncing.set(false);
      listIncomplete.set(true);
      listLoadMoreError.set(errorText(reason, 'Could not load automations.'));
    }
  };

  const retryLoadMore = () => {
    if (listSyncing()) return;
    const cont = pendingContinuation;
    const cursor = cont?.cursor ?? nextCursor();
    if (!cursor) return;
    const gen = ++listLoadGen;
    void fetchRemainingPages(
      cont?.rows ?? tasks(),
      cursor,
      cont?.revision ?? revision(),
      cont ? cont.sessionId : props.sessionFilter(),
      gen,
    );
  };

  effect(() => {
    const sid = props.sessionFilter();
    let activeSub = true;
    let subscription: { close(): Promise<void> } | null = null;
    const subGen = ++listLoadGen;
    hasCompleteSnapshot = false;
    pendingContinuation = null;
    confirmClearFinished.set(null);
    tasks.set([]);
    selectedId.set(null);
    loadedDetailId = null;
    detail.set(null);
    loading.set(true);
    listError.set('');
    listLoadMoreError.set('');
    listSyncing.set(false);
    listIncomplete.set(false);
    nextCursor.set(null);
    serverCounts.set(null);

    void (async () => {
      let reconnects = 0;
      try {
        while (alive && activeSub) {
          let opened: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchSchedules'>>> | null =
            null;
          let retry = false;
          try {
            opened = await host.subscribe('agent', 'watchSchedules', {
              kind: 'list',
              ...(sid ? { sessionId: sid } : {}),
            });
            if (!alive || !activeSub) return;
            subscription = opened;
            for (;;) {
              const page = await opened.next();
              if (!alive || !activeSub) return;
              if (page === null) {
                if (reconnects < 5) {
                  retry = true;
                  break;
                }
                if (subGen <= listLoadGen) {
                  listError.set(message('Could not load automations.'));
                }
                return;
              }
              reconnects = 0;
              if (page.kind !== 'page') continue;
              const gen = ++listLoadGen;
              revision.set(page.revision);
              serverCounts.set(page.counts ?? null);
              nextCursor.set(page.nextCursor ?? null);
              loading.set(false);
              listError.set('');
              if (page.nextCursor) {
                if (!hasCompleteSnapshot) {
                  tasks.set(page.tasks);
                }
                void fetchRemainingPages(page.tasks, page.nextCursor, page.revision, sid, gen);
              } else {
                pendingContinuation = null;
                tasks.set(page.tasks);
                hasCompleteSnapshot = true;
                listSyncing.set(false);
                listIncomplete.set(false);
                listLoadMoreError.set('');
              }
            }
          } catch (reason) {
            if (!alive || !activeSub) return;
            if (isObservationCancelled(reason) && reconnects < 5) {
              retry = true;
            } else {
              if (subGen <= listLoadGen) {
                listError.set(errorText(reason, 'Could not load automations.'));
              }
              return;
            }
          } finally {
            if (subscription === opened) subscription = null;
            await opened?.close().catch(() => {});
          }
          if (!retry) return;
          const delay = 250 * 2 ** reconnects;
          reconnects += 1;
          await new Promise((resolve) => setTimeout(resolve, delay));
        }
      } finally {
        if (alive && activeSub) loading.set(false);
      }
    })();

    cleanup(() => {
      activeSub = false;
      listLoadGen += 1;
      void subscription?.close();
    });
  });

  effect(() => {
    const hidden = Boolean(props.sessionFilter());
    roomReload();
    roomListError.set('');
    if (hidden) {
      roomTasks.set([]);
      roomLoading.set(false);
      return;
    }
    let active = true;
    roomLoading.set(true);
    const stop = watchSchedulePages(
      host,
      { room: true },
      () => active,
      {
        onRows: (rows) => {
          roomTasks.set(rows);
          roomLoading.set(false);
          roomListError.set('');
        },
        onError: (reason) => {
          roomLoading.set(false);
          roomListError.set(errorText(reason, 'Could not load scheduled messages.'));
        },
      },
      (row) => Boolean(row.room),
    );
    cleanup(() => {
      active = false;
      stop();
    });
  });

  const loadSessions = async (afterCursor: string | null) => {
    if (loadingSessions()) return;
    loadingSessions.set(true);
    sessionLoadError.set('');
    try {
      const result = await host.query('agent', 'list', {
        filter: 'all',
        rootsOnly: false,
        position: afterCursor ? { kind: 'after', cursor: afterCursor } : { kind: 'start' },
      });
      if (!alive) return;
      if (afterCursor === null) sessionsCatalogLoaded = true;
      sessionAutoLoadPaused.set(false);
      const before = sessions().length;
      const merged = [
        ...new Map([...sessions(), ...result.sessions].map((row) => [row.id, row])).values(),
      ];
      sessions.set(merged);
      nextSession.set(
        result.after && result.after !== afterCursor && merged.length > before
          ? result.after
          : null,
      );
    } catch (reason) {
      if (!alive) return;
      sessionAutoLoadPaused.set(true);
      sessionLoadError.set(errorText(reason, 'Could not load this panel.'));
    } finally {
      if (alive) loadingSessions.set(false);
    }
  };

  const ensureSessionLoaded = async (sessionId: string | null) => {
    if (sessionId && !sessions().some((row) => row.id === sessionId)) {
      try {
        const result = await host.query('agent', 'observe', { sessionId });
        if (alive && result.session) {
          sessions.set([result.session, ...sessions()]);
        }
      } catch {
        // Non-fatal if session was removed.
      }
    }
    if (!sessionsCatalogLoaded) void loadSessions(null);
  };

  const counts = computed(() => {
    const server = serverCounts();
    if (server) {
      return {
        active: server.active + server.paused,
        finished: server.finished,
        clearableFinished: server.clearableFinished,
        all: server.total,
        exact: true,
      };
    }
    const local = countAutomations(tasks(), props.sessionFilter());
    return {
      ...local,
      exact: !listIncomplete() && !listSyncing(),
    };
  });
  const filteredTasks = computed(() =>
    filterAutomations(tasks(), {
      tab: tab(),
      query: search(),
      sessionId: props.sessionFilter(),
    }),
  );
  const filteredRoomTasks = computed(() =>
    filterAutomations(roomTasks(), {
      tab: tab(),
      query: search(),
      sessionId: null,
    }),
  );

  // If user enters with 0 active tasks and some finished ones, default to Finished only on first load.
  let initializedTab = false;
  effect(() => {
    if (initializedTab || loading()) return;
    initializedTab = true;
    const c = counts();
    if (c.active === 0 && c.finished > 0) tab.set('finished');
  });

  // Keep selected task valid on wide split view without evicting page-2+ selections during partial loads.
  effect(() => {
    const visible = filteredTasks();
    const cur = selectedId();
    const completeSnapshot = !listSyncing() && !listIncomplete();
    if (cur && completeSnapshot && !tasks().some((t) => t.id === cur)) {
      selectedId.set(null);
      loadedDetailId = null;
      detail.set(null);
    }
    if (split() && !editor()) {
      const stillValid = cur && (!completeSnapshot || visible.some((t) => t.id === cur));
      if (!stillValid) {
        selectedId.set(visible[0]?.id ?? null);
      }
    }
  });

  const searchActive = () => hasActiveAutomationSearch(search());

  // Reset clear-finished confirmation whenever scope, search, loading, count, or tab changes.
  effect(() => {
    const sid = props.sessionFilter();
    const current = confirmClearFinished();
    if (
      shouldResetClearFinishedConfirmation({
        current,
        sessionId: sid,
        loading: loading(),
        tab: tab(),
        clearableFinished: counts().clearableFinished,
        search: search(),
      })
    ) {
      confirmClearFinished.set(null);
    }
  });

  const selectedSummary = computed(() => tasks().find((task) => task.id === selectedId()) ?? null);

  // Live detail sync whenever selectedId or catalog revision changes.
  // Never read detail() inside this effect — RPC responses allocate new objects every call.
  effect(() => {
    const id = selectedId();
    revision();
    if (!id) {
      detailRequest += 1;
      loadedDetailId = null;
      detail.set(null);
      loadingDetail.set(false);
      return;
    }
    const req = ++detailRequest;
    if (loadedDetailId !== id) {
      loadedDetailId = null;
      detail.set(null);
      invalidateScriptTest();
      loadingDetail.set(true);
    }
    void (async () => {
      try {
        const res = await host.query('agent', 'schedules', { kind: 'get', taskId: id });
        if (!alive || req !== detailRequest) return;
        if (res.kind === 'task') {
          loadedDetailId = res.detail?.task.id ?? null;
          detail.set(res.detail ?? null);
        }
      } catch (reason) {
        if (alive && req === detailRequest) {
          actionError.set(errorText(reason, 'Could not load automations.'));
        }
      } finally {
        if (alive && req === detailRequest) loadingDetail.set(false);
      }
    })();
  });

  const guardDirty = (action: () => void, onCancel?: () => void): boolean => {
    const current = editor();
    const draft = editorDraft();
    if (current && draft && isDraftDirty(draft, current.initial)) {
      const previous = pendingDiscard();
      if (previous) {
        pendingDiscard.set(null);
        previous.cancel?.();
      }
      pendingDiscard.set({
        run: () => {
          pendingDiscard.set(null);
          editor.set(null);
          editorDraft.set(null);
          actionError.set('');
          saveConflict.set(false);
          invalidateScriptTest();
          action();
        },
        cancel: onCancel,
      });
      return false;
    }
    action();
    return true;
  };
  props.registerLeaveGuard?.(guardDirty);

  const openEditor = async (mode: 'create' | 'edit' | 'duplicate', taskId?: string) => {
    if (pending()) return;
    actionError.set('');
    saveConflict.set(false);
    invalidateScriptTest();
    let loaded: AgentScheduledDetail | null = null;
    if (taskId) {
      pending.set(true);
      try {
        const res = await host.query('agent', 'schedules', { kind: 'get', taskId });
        if (!alive) return;
        if (res.kind !== 'task' || !res.detail) {
          actionError.set(message('This automation no longer exists.'));
          return;
        }
        loaded = res.detail;
      } catch (reason) {
        if (alive) actionError.set(errorText(reason, 'Could not load automations.'));
        return;
      } finally {
        if (alive) pending.set(false);
      }
    }
    const effect = loaded?.task.effect;
    const defaultSession =
      (effect?.kind === 'room_message' ? effect.roomId : effect?.target.sessionId) ??
      props.sessionFilter() ??
      props.selected();
    await ensureSessionLoaded(defaultSession);
    if (!alive) return;
    const initial = createEditorDraft(loaded, defaultSession, localTz, Date.now(), mode);
    editorDraft.set({ ...initial });
    editor.set({ mode, detail: loaded, initial });
  };

  const runChange = async (change: AgentScheduleChange): Promise<AgentScheduleResult | null> => {
    if (pending()) return null;
    pending.set(true);
    actionError.set('');
    saveConflict.set(false);
    try {
      const result = settingsValue(
        (await host.control('schedule', change)).reply,
      ) as AgentScheduleResult;
      if (!alive) return null;
      if (result.kind === 'conflict') {
        if (editor()) saveConflict.set(true);
        else actionError.set(message('Automation changed. Reopen it to edit the latest version.'));
        return result;
      }
      if (result.kind === 'rejected') {
        actionError.set(errorText(new Error(result.reason), 'Could not save the automation.'));
        return result;
      }
      return result;
    } catch (reason) {
      if (alive) actionError.set(errorText(reason, 'Could not save the automation.'));
      return null;
    } finally {
      if (alive) pending.set(false);
    }
  };

  const handleSave = async (change: AgentScheduleChange) => {
    const result = await runChange(change);
    if (!result || result.kind !== 'committed') return false;
    editor.set(null);
    editorDraft.set(null);
    selectedId.set(result.taskId);
    if (tab() === 'finished') tab.set('active');
    toast.show({
      id: 'automations.saved',
      tone: 'info',
      message: tr('Schedule change saved'),
    });
    return true;
  };

  const handleToggle = async (summary: AgentScheduledSummary) => {
    await runChange({
      kind: summary.status === 'paused' ? 'resume' : 'pause',
      taskId: summary.id,
      revision: summary.revision,
    });
  };

  const handleTriggerNow = async (summary: AgentScheduledSummary) => {
    const res = await runChange({
      kind: 'trigger_now',
      taskId: summary.id,
      revision: summary.revision,
    });
    if (res?.kind === 'committed') {
      toast.show({
        id: 'automations.triggered',
        tone: 'info',
        message: tr('Automation triggered'),
      });
    }
  };

  const handleDelete = async (summary: AgentScheduledSummary) => {
    const res = await runChange({
      kind: 'delete',
      taskId: summary.id,
      revision: summary.revision,
    });
    if (res?.kind === 'committed') {
      if (selectedId() === summary.id) {
        selectedId.set(null);
        loadedDetailId = null;
        detail.set(null);
        invalidateScriptTest();
      }
    }
  };

  const handleClearHistory = async (summary: AgentScheduledSummary) => {
    await runChange({
      kind: 'clear_history',
      taskId: summary.id,
      revision: summary.revision,
    });
  };

  const handleClearFinished = async () => {
    const confirmed = confirmClearFinished();
    confirmClearFinished.set(null);
    if (
      !confirmed ||
      confirmed.sessionId !== props.sessionFilter() ||
      !canBulkClearFinishedAutomations({
        loading: loading(),
        pending: pending(),
        tab: tab(),
        clearableFinished: counts().clearableFinished,
        search: search(),
      })
    )
      return;
    const res = await runChange({
      kind: 'clear_finished',
      sessionId: confirmed.sessionId,
    });
    if (res?.kind === 'cleared' && res.count > 0) {
      toast.show({
        id: 'automations.cleared',
        tone: 'info',
        message: tr('Cleared {count} finished automations', { count: res.count }),
      });
    }
  };

  const handleTestScript = async (sessionId: string, source: string, taskId?: string | null) => {
    const key = scriptTestKey(sessionId, source, taskId);
    const req = ++scriptTestReq;
    activeScriptTestKey = key;
    scriptTest.set({ kind: 'running', key });
    try {
      const res = settingsValue(
        (
          await host.control('testScheduleScript', {
            sessionId,
            source,
            ...(taskId ? { taskId } : {}),
          })
        ).reply,
      ) as AgentScheduleScriptTestResult;
      if (!alive || req !== scriptTestReq || activeScriptTestKey !== key) return;
      scriptTest.set({
        kind: 'done',
        key,
        ok: res.ok,
        triggered: res.triggered ?? null,
        stdout: res.stdout,
        stderr: res.stderr,
        error: res.error ?? null,
        durationMs: res.durationMs,
      });
    } catch (reason) {
      if (alive && req === scriptTestReq && activeScriptTestKey === key) {
        scriptTest.set({
          kind: 'failed',
          key,
          message: renderText(errorText(reason, 'Script reported an error')),
        });
      }
    }
  };

  const filteredSessionName = computed(() => {
    const sid = props.sessionFilter();
    if (!sid) return null;
    const fromTasks = tasks().find((t) => t.sessionId === sid)?.sessionTitle;
    if (fromTasks) return fromTasks;
    return sessions().find((s) => s.id === sid)?.title ?? sid;
  });

  const roomSectionVisible = () =>
    !props.sessionFilter() && (roomTasks().length > 0 || roomLoading() || Boolean(roomListError()));
  const globalEmpty = () =>
    !loading() &&
    !listError() &&
    !editor() &&
    !props.sessionFilter() &&
    counts().all === 0 &&
    !roomSectionVisible();
  const showRightPane = () => editor() !== null || selectedSummary() !== null;
  const showListColumn = () => !globalEmpty() && (split() || !showRightPane());
  const showDetailColumn = () => globalEmpty() || split() || showRightPane();
  const detailEmptyAction = () =>
    showDetailColumn() &&
    !editor() &&
    !selectedSummary() &&
    !loading() &&
    counts().all === 0 &&
    !roomSectionVisible();

  return (
    <View
      onLayout={({ bounds }) => {
        if (bounds.size.width > 0 && bounds.size.width !== paneWidth()) {
          paneWidth.set(bounds.size.width);
        }
      }}
      style={{ flex: 1, minHeight: 0, backgroundColor: theme().colors.background }}
    >
      <Header
        title={tr('Automations')}
        titleSlot={props.titleSlot?.()}
        commands={props.commands}
        browser={props.browserHeader()}
        actions={
          <If when={!editor() && !detailEmptyAction()}>
            <ActionButton
              label={tr('New automation')}
              icon="plus"
              tone="primary"
              disabled={pending()}
              onPress={() => guardDirty(() => void openEditor('create'))}
            />
          </If>
        }
      />

      <View style={{ flex: 1, minHeight: 0, flexDirection: 'row' }}>
        {/* Left list column */}
        <If when={showListColumn()}>
          <View
            style={{
              width: split() ? 330 : '100%',
              flexShrink: 0,
              minHeight: 0,
              borderRightWidth: split() ? theme().geometry.lineWidth : 0,
              borderRightColor: theme().colors.lineSoft,
              backgroundColor: leftColumnBg(),
            }}
          >
            <View style={{ padding: 12, gap: 10 }}>
              <If when={props.sessionFilter()}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 6,
                    paddingHorizontal: 10,
                    paddingVertical: 6,
                    borderRadius: resolveThemeNominalRadius(theme(), 8),
                    backgroundColor: theme().colors.raised,
                  }}
                >
                  <Text
                    style={[
                      {
                        ...resolveSecondaryTextStyle(theme()),
                        color: theme().colors.text,
                        flex: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {tr('Filtered by: {title}', { title: filteredSessionName() ?? '' })}
                  </Text>
                  <ActionButton
                    label={tr('Clear filter')}
                    icon="close"
                    iconOnly
                    tone="quiet"
                    onPress={props.clearSessionFilter}
                  />
                </View>
              </If>

              <SegmentedBar<AutomationTab>
                fullWidth
                value={tab()}
                options={[
                  { value: 'active', label: tr('Active tab'), count: counts().active },
                  { value: 'finished', label: tr('Finished tab'), count: counts().finished },
                  { value: 'all', label: tr('All') },
                ]}
                change={(nextTab) => tab.set(nextTab)}
              />

              <If when={counts().all + roomTasks().length > 5 || search().trim().length > 0}>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <Input
                    accessibilityLabel={tr('Search automations…')}
                    value={search()}
                    placeholder={tr('Search automations…')}
                    onChange={({ value }) => search.set(value)}
                    autoCapitalize="none"
                    autoCorrect={false}
                    style={{ ...fieldInputStyle(), flex: 1, height: 30 }}
                    focusStyle={{ borderColor: theme().colors.accent }}
                  />
                  <SearchClearButton
                    visible={Boolean(search().trim())}
                    onPress={() => search.set('')}
                  />
                </View>
              </If>

              <If when={!loading() && counts().clearableFinished > 0 && tab() !== 'active'}>
                <If
                  when={
                    !searchActive() &&
                    confirmClearFinished() !== null &&
                    confirmClearFinished()!.sessionId === props.sessionFilter()
                  }
                  else={
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                        paddingHorizontal: 8,
                        paddingVertical: 6,
                        borderRadius: resolveThemeNominalRadius(theme(), 8),
                        backgroundColor: theme().colors.surface,
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: theme().colors.lineSoft,
                      }}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: theme().colors.secondary,
                          flex: 1,
                        }}
                      >
                        {searchActive()
                          ? tr('Clear search to clear finished automations')
                          : counts().exact
                            ? tr('{count} finished', { count: counts().clearableFinished })
                            : tr('Finished tab')}
                      </Text>
                      <ActionButton
                        label={tr('Clear finished')}
                        icon="trash"
                        tone="danger"
                        disabled={pending() || loading() || searchActive()}
                        tooltip={
                          searchActive()
                            ? tr('Clear search to clear finished automations')
                            : undefined
                        }
                        onPress={() => {
                          if (!searchActive()) {
                            confirmClearFinished.set({ sessionId: props.sessionFilter() });
                          }
                        }}
                      />
                    </View>
                  }
                >
                  <View
                    style={{
                      padding: 8,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: theme().colors.surface,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.danger,
                      gap: 8,
                    }}
                  >
                    <Text
                      style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}
                    >
                      {counts().exact
                        ? tr('Delete {count} finished automations?', {
                            count: counts().clearableFinished,
                          })
                        : tr('Delete all finished automations?')}
                    </Text>
                    <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 6 }}>
                      <ActionButton
                        label={tr('Cancel')}
                        tone="quiet"
                        disabled={pending()}
                        onPress={() => confirmClearFinished.set(null)}
                      />
                      <ActionButton
                        label={tr('Clear finished')}
                        tone="danger"
                        primaryDanger
                        disabled={pending() || loading()}
                        onPress={() => void handleClearFinished()}
                      />
                    </View>
                  </View>
                </If>
              </If>
            </View>

            <If when={!appUpdater.isInstalling() && Boolean(listError())}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: leftColumnText().danger,
                  paddingHorizontal: 12,
                  paddingBottom: 8,
                }}
              >
                {listError()}
              </Text>
            </If>

            <If when={!appUpdater.isInstalling() && !listError() && Boolean(listLoadMoreError())}>
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                  paddingHorizontal: 12,
                  paddingBottom: 8,
                }}
              >
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    color: leftColumnText().danger,
                    flex: 1,
                  }}
                >
                  {listLoadMoreError()}
                </Text>
                <ActionButton
                  label={tr('Retry')}
                  tone="quiet"
                  disabled={listSyncing()}
                  onPress={retryLoadMore}
                />
              </View>
            </If>

            <Scroll
              style={{ flex: 1, minHeight: 0 }}
              contentStyle={{ paddingHorizontal: 8, paddingBottom: 16, gap: 4 }}
            >
              <If when={loading()}>
                <View style={{ padding: 16 }}>
                  <LoadingIndicator label={tr('Loading…')} color={theme().colors.muted} />
                </View>
              </If>

              <If
                when={
                  !loading() &&
                  filteredTasks().length === 0 &&
                  !listError() &&
                  !roomSectionVisible()
                }
              >
                <View style={{ padding: 24, alignItems: 'center', gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color: theme().colors.muted,
                      textAlign: 'center',
                    }}
                  >
                    {search().trim()
                      ? tr('No matching automations')
                      : tab() === 'finished'
                        ? tr('No finished automations')
                        : tr('No automations yet')}
                  </Text>
                </View>
              </If>

              <Each of={filteredTasks()} key={(item) => item.id}>
                {(item) => {
                  const active = () => !editor() && selectedId() === item().id;
                  const finished = () => isFinishedStatus(item().status);
                  const subtitle = () => {
                    const sched = formatScheduleCaption(item().schedule, item().timezone, localTz);
                    const target = item().sessionTitle || workspaceLabel(item().workspacePath);
                    return target ? `${sched} · ${target}` : sched;
                  };
                  const statusLine = () => {
                    const t = item();
                    if (t.pendingFire)
                      return {
                        text: tr('Automation is delivering a message'),
                        tone: 'accent' as const,
                      };
                    if (t.lastError) {
                      return {
                        text: renderText(errorText(new Error(t.lastError), 'Automation failed')),
                        tone: 'danger' as const,
                      };
                    }
                    if (finished() && t.lastOutcome && t.lastOutcome !== 'ok') {
                      return {
                        text: tr(outcomeLabelKey(t.lastOutcome)),
                        tone: t.lastOutcome === 'failed' ? ('danger' as const) : ('muted' as const),
                      };
                    }
                    if (t.status === 'active' && t.nextFireAt != null) {
                      return {
                        text: tr(
                          t.script
                            ? 'Automation next check: {time}'
                            : 'Automation next run: {time}',
                          { time: formatDateTime(t.nextFireAt) },
                        ),
                        tone: 'muted' as const,
                      };
                    }
                    if (t.status === 'paused') {
                      return { text: tr('Schedule paused'), tone: 'muted' as const };
                    }
                    const when = t.lastFireAt ?? t.updatedAt;
                    const base = `${tr(statusLabelKey(t.status))} · ${formatDateTime(when)}`;
                    return {
                      text:
                        t.fireCount > 0
                          ? `${base} · ${tr('{count} runs', { count: t.fireCount })}`
                          : base,
                      tone: 'muted' as const,
                    };
                  };

                  return (
                    <View
                      style={{
                        borderRadius: resolveThemeNominalRadius(theme(), 8),
                        ...(active()
                          ? resolveSelectedRowStyle(theme())
                          : { backgroundColor: 'transparent' }),
                        flexDirection: 'row',
                        alignItems: 'flex-start',
                        paddingRight: 8,
                      }}
                    >
                      <Button
                        accessibilityLabel={item().title}
                        selected={active()}
                        onPress={() =>
                          guardDirty(() => {
                            editor.set(null);
                            editorDraft.set(null);
                            actionError.set('');
                            selectedId.set(item().id);
                          })
                        }
                        emphasis={active() ? 'bare' : 'subtle'}
                        surface="panel"
                        backdrop={leftColumnBg()}
                        style={{
                          flex: 1,
                          minWidth: 0,
                          minHeight: 0,
                          flexDirection: 'column',
                          alignItems: 'stretch',
                          paddingHorizontal: 10,
                          paddingVertical: 9,
                          borderRadius: resolveThemeNominalRadius(theme(), 8),
                          gap: 3,
                        }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <View
                          style={[
                            { flexDirection: 'row', alignItems: 'center', gap: 7 },
                            { pointerEvents: 'none' },
                          ]}
                        >
                          <StatusDot
                            status={item().status}
                            hasError={Boolean(item().lastError)}
                            pending={Boolean(item().pendingFire)}
                          />
                          <Text
                            style={[
                              {
                                ...resolveReadingTextStyle(theme()),
                                color: finished()
                                  ? leftColumnText().secondary
                                  : leftColumnText().text,
                                fontWeight: active() ? FONT_WEIGHTS.medium : undefined,
                                flex: 1,
                                minWidth: 0,
                              },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {item().title}
                          </Text>
                          <RoomHomeLabel title={() => item().homeRoomTitle} />
                        </View>
                        <Text
                          style={[
                            {
                              ...resolveSecondaryTextStyle(theme()),
                              color: leftColumnText().secondary,
                              paddingLeft: 15,
                            },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {subtitle()}
                        </Text>
                        <Text
                          style={[
                            {
                              ...resolveSecondaryTextStyle(theme()),
                              paddingLeft: 15,
                              color:
                                statusLine().tone === 'danger'
                                  ? leftColumnText().danger
                                  : statusLine().tone === 'accent'
                                    ? leftColumnText().accent
                                    : leftColumnText().muted,
                            },
                            { numberOfLines: 1, textOverflow: 'ellipsis' },
                          ]}
                        >
                          {statusLine().text}
                        </Text>
                      </Button>

                      <If when={!finished()}>
                        <View style={{ paddingTop: 10, paddingLeft: 4 }}>
                          <SettingsSwitchControl
                            accessibilityLabel={tr(
                              item().status === 'paused' ? 'Resume automation' : 'Pause automation',
                            )}
                            checked={item().status === 'active'}
                            disabled={pending()}
                            onChange={() => void handleToggle(item())}
                          />
                        </View>
                      </If>
                    </View>
                  );
                }}
              </Each>

              <If when={roomSectionVisible()}>
                <View
                  style={{
                    marginTop: 12,
                    paddingTop: 10,
                    gap: 4,
                    borderTopWidth: theme().geometry.lineWidth,
                    borderTopColor: theme().colors.lineSoft,
                  }}
                >
                  <Text
                    style={{
                      ...resolveSectionHeaderStyle(theme()),
                      paddingHorizontal: 10,
                      paddingVertical: 4,
                    }}
                  >
                    {tr('Scheduled in rooms ({count})', { count: filteredRoomTasks().length })}
                  </Text>
                  <If when={roomLoading() && roomTasks().length === 0}>
                    <View style={{ paddingHorizontal: 10, paddingVertical: 6 }}>
                      <LoadingIndicator label={tr('Loading…')} color={theme().colors.muted} />
                    </View>
                  </If>
                  <If
                    when={
                      !roomLoading() &&
                      !roomListError() &&
                      roomTasks().length > 0 &&
                      filteredRoomTasks().length === 0
                    }
                  >
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(theme()),
                        color: theme().colors.muted,
                        paddingHorizontal: 10,
                        paddingVertical: 8,
                      }}
                    >
                      {search().trim()
                        ? tr('No matching automations')
                        : tab() === 'finished'
                          ? tr('No finished automations')
                          : tr('No automations yet')}
                    </Text>
                  </If>
                  <Each of={filteredRoomTasks()} key={(task) => task.id}>
                    {(item) => {
                      const task = () => item();
                      const roomTitle = () =>
                        task().sessionTitle || task().workspacePath || tr('Room');
                      const statusLine = () => {
                        const t = task();
                        if (t.pendingFire) {
                          return {
                            text: tr('Automation is delivering a message'),
                            tone: 'accent' as const,
                          };
                        }
                        if (t.lastError) {
                          return {
                            text: renderText(
                              errorText(new Error(t.lastError), 'Scheduled message failed.'),
                            ),
                            tone: 'danger' as const,
                          };
                        }
                        if (isFinishedStatus(t.status) && t.lastOutcome && t.lastOutcome !== 'ok') {
                          return {
                            text: tr(outcomeLabelKey(t.lastOutcome)),
                            tone:
                              t.lastOutcome === 'failed' ? ('danger' as const) : ('muted' as const),
                          };
                        }
                        const caption = formatScheduleCaption(t.schedule, t.timezone, localTz);
                        if (t.status === 'active' && t.nextFireAt != null) {
                          return {
                            text: `${caption} · ${tr(
                              t.script
                                ? 'Automation next check: {time}'
                                : 'Automation next run: {time}',
                              { time: formatDateTime(t.nextFireAt, t.timezone) },
                            )}`,
                            tone: 'muted' as const,
                          };
                        }
                        if (t.status === 'paused') {
                          return {
                            text: `${caption} · ${tr('Schedule paused')}`,
                            tone: 'muted' as const,
                          };
                        }
                        const when = t.lastFireAt ?? t.updatedAt;
                        return {
                          text: `${caption} · ${tr(statusLabelKey(t.status))} · ${formatDateTime(when, t.timezone)}`,
                          tone: 'muted' as const,
                        };
                      };
                      return (
                        <Button
                          accessibilityLabel={task().title}
                          onPress={() => guardDirty(() => props.openConversation(task().sessionId))}
                          emphasis="subtle"
                          surface="panel"
                          backdrop={leftColumnBg()}
                          style={{
                            minHeight: 0,
                            flexDirection: 'row',
                            alignItems: 'flex-start',
                            justifyContent: 'flex-start',
                            gap: 7,
                            paddingHorizontal: 10,
                            paddingVertical: 8,
                            borderRadius: resolveThemeNominalRadius(theme(), 8),
                          }}
                          focusStyle={resolveFocusRingStyle(theme())}
                        >
                          <View style={{ paddingTop: 4 }}>
                            <StatusDot
                              status={task().status}
                              hasError={Boolean(task().lastError)}
                              pending={Boolean(task().pendingFire)}
                            />
                          </View>
                          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                            <Text
                              style={[
                                {
                                  ...resolveReadingTextStyle(theme()),
                                  color: isFinishedStatus(task().status)
                                    ? leftColumnText().secondary
                                    : leftColumnText().text,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {task().title}
                            </Text>
                            <Text
                              style={[
                                {
                                  ...resolveSecondaryTextStyle(theme()),
                                  color: leftColumnText().secondary,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {roomTitle()}
                            </Text>
                            <Text
                              style={[
                                {
                                  ...resolveSecondaryTextStyle(theme()),
                                  color:
                                    statusLine().tone === 'danger'
                                      ? leftColumnText().danger
                                      : statusLine().tone === 'accent'
                                        ? leftColumnText().accent
                                        : leftColumnText().muted,
                                },
                                { numberOfLines: 2, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {statusLine().text}
                            </Text>
                          </View>
                        </Button>
                      );
                    }}
                  </Each>
                  <If when={Boolean(roomListError())}>
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                        paddingHorizontal: 10,
                        paddingBottom: 4,
                      }}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: leftColumnText().danger,
                          flex: 1,
                        }}
                      >
                        {roomListError()}
                      </Text>
                      <ActionButton
                        label={tr('Retry')}
                        tone="quiet"
                        onPress={() => roomReload.set(roomReload() + 1)}
                      />
                    </View>
                  </If>
                </View>
              </If>
            </Scroll>
          </View>
        </If>

        {/* Right detail / editor column */}
        <If when={showDetailColumn()}>
          <View
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: 0,
              backgroundColor: theme().colors.background,
            }}
          >
            <If when={!split() && showRightPane()}>
              <View
                style={{
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                  borderBottomWidth: theme().geometry.lineWidth,
                  borderBottomColor: theme().colors.lineSoft,
                }}
              >
                <ActionButton
                  label={tr('Back')}
                  icon="back"
                  tone="quiet"
                  onPress={() =>
                    guardDirty(() => {
                      editor.set(null);
                      editorDraft.set(null);
                      selectedId.set(null);
                    })
                  }
                />
              </View>
            </If>

            <If when={editor()}>
              {(current) => (
                <AutomationEditor
                  session={current()}
                  draft={() => editorDraft() ?? current().initial}
                  sessions={sessions}
                  hasMoreSessions={() => nextSession() !== null}
                  loadingSessions={loadingSessions}
                  sessionAutoLoadPaused={sessionAutoLoadPaused}
                  sessionLoadError={sessionLoadError}
                  loadMoreSessions={() => {
                    const cursor = nextSession();
                    if (cursor) void loadSessions(cursor);
                  }}
                  retrySessions={() => {
                    sessionAutoLoadPaused.set(false);
                    sessionLoadError.set('');
                    void loadSessions(nextSession());
                  }}
                  onOpenSessions={() => {
                    if (!sessionsCatalogLoaded && !sessionAutoLoadPaused()) {
                      void loadSessions(null);
                    }
                  }}
                  pending={pending}
                  saveError={actionError}
                  conflict={saveConflict}
                  onDraftChange={(draft) => editorDraft.set(draft)}
                  onSave={handleSave}
                  onReloadConflict={() => {
                    const id = current().detail?.task.id;
                    if (id) void openEditor('edit', id);
                  }}
                  onCancel={() =>
                    guardDirty(() => {
                      editor.set(null);
                      editorDraft.set(null);
                      actionError.set('');
                      saveConflict.set(false);
                    })
                  }
                  onTestScript={handleTestScript}
                  scriptTest={scriptTest}
                />
              )}
            </If>

            <If when={editor() ? null : selectedSummary()}>
              {(current) => (
                <AutomationDetailPane
                  summary={current}
                  detail={detail}
                  loadingDetail={loadingDetail}
                  pending={pending}
                  actionError={actionError}
                  scriptTest={scriptTest}
                  onToggle={() => void handleToggle(current())}
                  onTriggerNow={() => void handleTriggerNow(current())}
                  onEdit={() => void openEditor('edit', current().id)}
                  onDuplicate={() => void openEditor('duplicate', current().id)}
                  onDelete={() => void handleDelete(current())}
                  onClearHistory={() => void handleClearHistory(current())}
                  onOpenConversation={(id) => {
                    const target = current();
                    const home = id === target.sessionId ? target.homeRoomSessionId : undefined;
                    guardDirty(() => props.openConversation(id, home));
                  }}
                  onTestScript={(sid, src, tid) => void handleTestScript(sid, src, tid)}
                />
              )}
            </If>

            <If when={!editor() && !selectedSummary() && !loading()}>
              <View
                style={{
                  flex: 1,
                  alignItems: 'center',
                  justifyContent: 'center',
                  padding: 32,
                  gap: 12,
                }}
              >
                <Icon name="activity" color={theme().colors.muted} size={28} />
                <Text
                  style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.secondary }}
                >
                  {tr(
                    counts().all === 0 && !roomSectionVisible()
                      ? 'No automations yet'
                      : counts().all === 0
                        ? 'Room schedules are managed in their Room'
                        : 'Select an automation',
                  )}
                </Text>
                <If when={counts().all === 0 && !roomSectionVisible()}>
                  <ActionButton
                    label={tr('New automation')}
                    icon="plus"
                    tone="primary"
                    onPress={() => void openEditor('create')}
                  />
                </If>
              </View>
            </If>
          </View>
        </If>
      </View>

      <If when={pendingDiscard()}>
        {(proceed) => (
          <SettingsDiscard
            name={editorDraft()?.title.trim() || undefined}
            onDiscard={() => proceed().run()}
            onKeep={() => {
              const current = pendingDiscard();
              pendingDiscard.set(null);
              current?.cancel?.();
            }}
          />
        )}
      </If>
    </View>
  );
}
