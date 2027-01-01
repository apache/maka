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

import { formatDuration } from './duration';
import { executorUsageSummary } from './TurnUsage';
import { LOADER_TOKENS } from './agentLoader';
import { AgentLoader, FadingText, ThinkingPeek, type AgentLoaderState } from './Loading';
import { createText, errorText } from './text';
import { displayText, tr } from './locale';
import {
  Canvas,
  cleanup,
  computed,
  effect,
  inputAction,
  List,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import type { JSX, ListRef, Signal, ViewRef } from 'nsh';
import type { AnimatedValue } from 'nsh';
import { platform, reduceMotion, windowSize } from 'nsh';
import { activityMessage, type Row } from './history';
import type { BindSearchHighlight, PreviewSearchHighlighter } from './conversationFindCore';
import { MessageRow, type MessageViewState } from './MessageRow';
import type { MessageSenders } from './messageSenders';
import type { ProcessGroup, TurnPresentation } from './processGroups';
import {
  canonicalCallForTool,
  groupHasAgentMessages,
  groupLatestToolPresentation,
  resolvedWorkKinds,
  groupThought,
  resolveActiveGroupTitle,
  shouldSuppressRedundantWorkingGroup,
  turnOutcome,
  turnThought,
} from './processGroups';
import {
  Button,
  DISCLOSURE_LEADING_SLOT,
  DisclosureChevron,
  FONT_SIZES,
  Tooltip,
  animateDisclosure,
  layeredColor,
  resolveControlStyle,
  resolveDisclosureContentInset,
  resolveDisclosureTitleStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveSecondaryTextStyle,
  resolveSheetStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Disclosure } from './Disclosure';
import { BakaReplyHeader, type MergedBakaHeaderProps } from './BakaReply';
import { resolveInlineSummaryEmphasis } from './compactTurnHeaderCore';
import { Icon } from './Icon';
import {
  aggregateQuietRunStats,
  formatQuietRunLiveMeta,
  formatQuietRunSummary,
  formatQuietTurnLabel,
  type TurnActivityTotals,
} from './bakaQuietRuns';
import { ToolImageStrip, type ImagePreview, type ToolImageRef } from './ToolImage';
import type { HistoryTool } from '../../../../packages/plugin-sdk/src/index.js';
import { LiveToolRow } from './ToolCard';
import { runningToolActivityTitle, type RunningToolCall, type ToolActivity } from './toolActivity';
import { viewRuntimeContext } from './plugins/viewContext';
import {
  activityIcon,
  activityPresentation,
  activityTitle,
  rendererTitle,
  resolveToolPresentation,
  type ToolRendererLookup,
} from './toolActivityPresentation';
import { cardFamily, type ToolFamily } from './toolCards';

// On the desktop a group sits close under the turn's summary, so the two read
// as one block, and the reply below starts about a paragraph's gap away.
const panelStyle = {
  marginTop: platform.idiom === 'terminal' ? 8 : 0,
  marginBottom: 8,
  gap: 8,
  padding: 0,
  borderWidth: 0,
};
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const layeredSelected = (fill: string) => {
  const t = useResolvedTheme();
  return t.terminal
    ? t.colors.raised
    : layeredColor(fill, t.colors.text, 'selected', t.dark, t.highContrast);
};
const groupHeaderHeight = () => {
  const t = useResolvedTheme();
  const ctrl = resolveControlStyle(t, { touch: isTouchIdiom() });
  return Math.max(
    ctrl.minHeight,
    resolveSecondaryTextStyle(t).lineHeight + 2 * ctrl.paddingVertical,
  );
};
const memberGap = platform.idiom === 'terminal' ? 6 : 0;
const activityFollowThreshold = () => resolveSecondaryTextStyle(useResolvedTheme()).lineHeight;
const activityEdgeFadeHeight = 14;

export type LiveActivity = {
  kind: 'working' | 'thinking' | 'response' | 'waiting_for_user' | 'retrying';
  detail: string;
  rowId?: string;
};
export type TurnViewState = {
  /** The user's own choice to open or fold the turn's work; null until they make one. */
  expanded: Signal<boolean | null>;
  /** Seen running and not yet given its outcome, which arrives a moment after the run ends. */
  ran: boolean;
};
export type GroupViewState = {
  open: Signal<boolean>;
  following: Signal<boolean>;
  offset: AnimatedValue;
  measured: Map<string, { width: number; height: number }>;
  lease: number;
  opening?: 'top' | 'bottom';
  revealRow?: string;
  visibleRows: Signal<ReadonlySet<string>>;
  rowNodes: Map<string, ViewRef>;
  list?: ListRef;
  requestFocus?: boolean;
};

export function turnElapsedMs(turn: TurnPresentation, now?: number): number | null {
  const start = turn.timing?.startedAt;
  const end = turn.timing?.finished?.at ?? now;
  return start == null || end == null || end < start ? null : end - start;
}

function duration(turn: TurnPresentation, now?: number): string {
  const time = turnElapsedMs(turn, now);
  return time === null ? '' : formatDuration(time);
}

export function countGroupActivity(
  groups: readonly ProcessGroup[],
  row: (id: string) => Row | undefined,
): TurnActivityTotals {
  const counts: TurnActivityTotals = { thoughts: 0, tools: 0, messages: 0 };
  for (const group of groups) {
    const work = groupWork(group, row);
    // A summary covers every recorded step; only unpersisted live rows are newer.
    const ids = work ? group.rowIds.filter((id) => liveStepRow(row(id))) : group.rowIds;
    if (work) {
      counts.thoughts += work.thoughts;
      counts.tools += work.tools + ids.filter((id) => row(id)?.tool).length;
      counts.messages += work.messages;
    } else counts.tools += group.toolIds.length;
    for (const id of ids) {
      const kind = stepKind(row(id));
      if (kind?.kind === 'thought') counts.thoughts += 1;
      if (kind?.kind === 'message') counts.messages += 1;
    }
  }
  return counts;
}

export function countTurnActivity(
  turn: TurnPresentation,
  groups: readonly ProcessGroup[],
  row: (id: string) => Row | undefined,
): TurnActivityTotals {
  if (turn.foldedWork) {
    return {
      thoughts: turn.foldedWork.thoughts,
      tools: turn.foldedWork.tools,
      messages: turn.foldedWork.messages,
    };
  }
  return countGroupActivity(groups, row);
}

/** What a turn's work did, counted over its groups: "2 thoughts · 3 tools". */
export function activityCounts(
  groups: readonly ProcessGroup[],
  row: (id: string) => Row | undefined,
): string {
  return activityCountLabel(countGroupActivity(groups, row));
}

type StepKind = NonNullable<Row['work']>['last'];

export function groupWork(group: ProcessGroup, row: (id: string) => Row | undefined) {
  return group.workRowId ? row(group.workRowId)?.work : undefined;
}

function liveStepRow(value: Row | undefined): boolean {
  return value !== undefined && value.position === undefined;
}

function stepKind(value: Row | undefined): StepKind | undefined {
  if (value?.tool) {
    return { kind: 'tool', presentation: resolveToolPresentation(value.tool.call) ?? null };
  }
  if (value?.field === 'thinking') return { kind: 'thought' };
  if (value?.role === 'user' && activityMessage(value.origin)) return { kind: 'message' };
  return undefined;
}

function activityCountLabel({
  thoughts,
  tools,
  messages,
}: Pick<NonNullable<Row['foldedWork']>, 'thoughts' | 'tools' | 'messages'>) {
  return [
    thoughts ? tr('turn.thoughts_count', { count: thoughts }) : '',
    tools ? tr('turn.tools_count', { count: tools }) : '',
    messages ? tr('turn.agent_messages_count', { count: messages }) : '',
  ]
    .filter(Boolean)
    .join(' · ');
}

export { canonicalCallForTool };

type CanonicalCall = RunningToolCall | null | undefined;

function runningToolTitle(
  tool: ToolActivity,
  call: CanonicalCall,
  plugins?: ToolRendererLookup | null,
): string {
  return runningToolActivityTitle(tool, call, {
    preparing: tr('Preparing tool'),
    running: tr('Running tool'),
    displayText,
    activityTitle: (value) => activityTitle(value, plugins),
  });
}

/** What a turn at work is doing: its wait, its tool, or its thinking. */
export function liveActivityTitle(
  activity: LiveActivity,
  tool: ToolActivity | undefined,
  call?: CanonicalCall,
  plugins?: ToolRendererLookup | null,
): string {
  if (activity.kind === 'waiting_for_user') return tr('Waiting for your response');
  if (activity.kind === 'retrying') return tr('Waiting to retry');
  if (tool) return runningToolTitle(tool, call, plugins);
  return activity.kind === 'thinking' ? tr('Analyzing the request') : tr('Working…');
}

function TrajectoryLinkButton(props: { onPress: () => void; iconOnly?: () => boolean }) {
  const theme = () => useResolvedTheme();
  const panelText = () => resolveInteractiveSurfaceTextColors(theme(), 'panel');
  const compact = () => props.iconOnly?.() ?? false;
  return (
    <Button
      emphasis="subtle"
      surface="panel"
      accessibilityLabel={tr('View trajectory')}
      tooltip={<Tooltip content={tr('View trajectory')} />}
      onPress={props.onPress}
      style={{
        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
        paddingHorizontal: compact() ? 6 : 8,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
      }}
    >
      <If when={!compact()}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: panelText().muted }}>
          {tr('View trajectory')}
        </Text>
      </If>
      <Icon name="arrow" size={12} color={panelText().muted} />
    </Button>
  );
}

const quietRunNestedIndent = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { marginLeft: 2, paddingLeft: 2 }
    : {
        marginLeft: Math.max(0, resolveDisclosureContentInset(theme, 0) - 8),
        paddingLeft: 10,
        borderLeftWidth: theme.geometry.lineWidth,
        borderLeftColor: theme.colors.lineSoft,
      };
};

function SummaryStatusContent(props: {
  compact?: boolean;
  expanded: () => boolean;
  canFold: () => boolean;
  running: () => boolean;
  failed: () => boolean;
  emphasized?: () => boolean;
  marked?: () => boolean;
  loaderState: () => AgentLoaderState;
  onMarkSettled?: () => void;
  displayTitle: () => string;
  liveMeta: () => string | null;
  label: () => string;
}) {
  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', {
      includeSelected: Boolean(props.compact),
    });
  const liveTextStyle = () =>
    props.compact
      ? { fontSize: FONT_SIZES.small, lineHeight: 18 }
      : resolveSecondaryTextStyle(theme());
  const staticTextColor = () =>
    props.failed()
      ? panelText().danger
      : props.running() || (props.compact && props.expanded())
        ? panelText().secondary
        : panelText().muted;
  const chevronColor = () =>
    props.compact && props.expanded() ? panelText().secondary : panelText().muted;
  return (
    <If
      when={platform.idiom !== 'terminal' && props.running()}
      else={
        <>
          <If when={Boolean(props.compact)}>
            <If
              when={Boolean(props.marked?.())}
              else={
                <If when={props.canFold()}>
                  <DisclosureChevron open={props.expanded()} size={12} color={chevronColor()} />
                </If>
              }
            >
              <AgentLoader
                size={12}
                nudgeY={0}
                state={props.loaderState}
                onSettled={props.onMarkSettled}
              />
            </If>
          </If>
          <Text
            style={[
              props.compact
                ? {
                    fontSize: FONT_SIZES.small,
                    lineHeight: 18,
                    color: staticTextColor(),
                    fontVariant: ['tabular-nums'],
                    minWidth: 0,
                    flexShrink: 1,
                  }
                : {
                    ...resolveDisclosureTitleStyle(theme()),
                    color: staticTextColor(),
                    fontVariant: ['tabular-nums'],
                  },
              singleLineText,
            ]}
          >
            {props.label()}
          </Text>
        </>
      }
    >
      <View
        role="status"
        style={{
          ...(props.compact ? { flexShrink: 1 } : { flex: 1 }),
          minWidth: 0,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
        }}
      >
        <If when={Boolean(props.compact && props.marked?.())}>
          <AgentLoader
            size={12}
            nudgeY={0}
            state={props.loaderState}
            onSettled={props.onMarkSettled}
          />
        </If>
        <FadingText
          text={props.displayTitle()}
          style={liveTextStyle()}
          color={panelText().secondary}
          shimmer={props.loaderState() === 'thinking' || props.loaderState() === 'working'}
        />
        <If when={Boolean(props.liveMeta())}>
          <Text
            style={{
              ...liveTextStyle(),
              color: panelText().muted,
              flexShrink: 0,
              fontVariant: ['tabular-nums'],
            }}
          >
            {`· ${props.liveMeta()!}`}
          </Text>
        </If>
        <If when={props.canFold()}>
          <DisclosureChevron open={props.expanded()} size={12} color={chevronColor()} />
        </If>
      </View>
    </If>
  );
}

function InlineSummaryTrigger(props: {
  accessibilityLabel: string;
  expanded: () => boolean;
  canFold: () => boolean;
  running: () => boolean;
  marked: () => boolean;
  failed: () => boolean;
  emphasized: () => boolean;
  loaderState: () => AgentLoaderState;
  onMarkSettled: () => void;
  displayTitle: () => string;
  liveMeta: () => string | null;
  label: () => string;
  onPress: () => void;
}) {
  const pillClass = () => {
    if (platform.idiom === 'terminal') return undefined;
    const transition = reduceMotion()
      ? ''
      : ' transition-opacity duration-150 ease-[cubic-bezier(0,0,0.2,1)]';
    if (props.emphasized()) return `opacity-100${transition}`;
    return `opacity-70 hover:opacity-100 focus:opacity-100${transition}`;
  };
  return (
    <Button
      emphasis="subtle"
      surface="panel"
      accessibilityLabel={props.accessibilityLabel}
      disabled={!props.canFold()}
      selected={props.expanded()}
      onPress={props.onPress}
      class={pillClass()}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
        minHeight: 22,
        paddingHorizontal: 6,
        paddingVertical: 0,
        marginHorizontal: -2,
        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 6),
        minWidth: 0,
        flexShrink: 1,
        backgroundColor: props.expanded()
          ? useResolvedTheme().surfaces.panel.states.quiet
          : 'transparent',
      }}
      hoverStyle={{ backgroundColor: useResolvedTheme().surfaces.panel.states.hover }}
      activeStyle={{ backgroundColor: useResolvedTheme().surfaces.panel.states.press }}
      focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
    >
      <SummaryStatusContent
        compact
        expanded={props.expanded}
        canFold={props.canFold}
        running={props.running}
        failed={props.failed}
        emphasized={props.emphasized}
        marked={props.marked}
        loaderState={props.loaderState}
        onMarkSettled={props.onMarkSettled}
        displayTitle={props.displayTitle}
        liveMeta={props.liveMeta}
        label={props.label}
      />
    </Button>
  );
}

export function TurnSummary(props: {
  joinsNext?: boolean;
  mergedHeader?: () => MergedBakaHeaderProps | undefined;
  turn: () => TurnPresentation;
  state: TurnViewState;
  groups: () => readonly ProcessGroup[];
  row(id: string): Row | undefined;
  expanded: () => boolean;
  canFold: () => boolean;
  /** Suppress context token watermark on collapsed Baka chat summary rows; keep it when expanded. */
  hideCollapsedUsage?: boolean;
  /** Optional jump into Trajectory view when expanded. */
  onOpenTrajectory?: () => void;
  /** What the turn is doing right now, for its row while its work is folded. */
  doing?: () => string | null;
  /** The turn at work waits for the user: its header says so even with its work open. */
  waiting?: () => boolean;
  /** Live interruption or transport fallback notice, shown whether work is open or folded. */
  recovery?: () => string | null;
  loaderState?: () => AgentLoaderState;
  toggle(open: boolean): void;
  /** Inline table-of-contents trigger docked on the right side of the summary row. */
  toc?: JSX.Element | ((options: { iconOnly: () => boolean }) => JSX.Element);
  /** Whether the inline table-of-contents trigger currently has sections to render. */
  hasToc?: () => boolean;
  /** Folded work keeps its images in reach; open work shows them on each tool. */
  images?: {
    sessionId: string;
    through: () => number;
    refs: () => ToolImageRef[];
    total?: () => number | undefined;
    all?(): Promise<HistoryTool[]>;
  };
}) {
  const running = computed(() => {
    const turn = props.turn();
    if (turnOutcome(turn) !== null) return (props.state.ran = false);
    return (props.state.ran ||= turn.active);
  });
  const clock = signal<number | undefined>(undefined);
  effect(() => {
    if (!running()) return;
    clock.set(Date.now());
    const timer = setInterval(() => clock.set(Date.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  const usage = () => {
    const turn = props.turn();
    return !running() && turn.finalOutputIds.length === 0 ? turn.timing?.executorUsage : null;
  };
  const liveLoaderState = computed<AgentLoaderState>(() => {
    if (props.loaderState) return props.loaderState();
    return props.waiting?.() ? 'waiting' : 'thinking';
  });
  const marked = signal(platform.idiom !== 'terminal' && untracked(running));
  const loaderState = signal<AgentLoaderState>(untracked(liveLoaderState));
  let clearTerminalTimer: ReturnType<typeof setTimeout> | null = null;
  const clearTerminal = () => {
    if (clearTerminalTimer !== null) {
      clearTimeout(clearTerminalTimer);
      clearTerminalTimer = null;
    }
  };
  const onMarkSettled = () => {
    if (untracked(running)) return;
    clearTerminal();
    clearTerminalTimer = setTimeout(() => {
      clearTerminalTimer = null;
      if (!untracked(running)) marked.set(false);
    }, LOADER_TOKENS.terminalHoldMs);
  };
  cleanup(clearTerminal);
  let prevRunning = untracked(running);
  effect(() => {
    if (platform.idiom === 'terminal') {
      clearTerminal();
      marked.set(false);
      prevRunning = running();
      return;
    }
    const nowRunning = running();
    if (nowRunning) {
      clearTerminal();
      loaderState.set(liveLoaderState());
      marked.set(true);
    } else if (prevRunning) {
      const outcome = turnOutcome(props.turn());
      clearTerminal();
      if (outcome === 'aborted') {
        marked.set(false);
      } else {
        loaderState.set(outcome === 'failed' ? 'error' : 'done');
        marked.set(true);
      }
    }
    prevRunning = nowRunning;
  });
  const renderTurnMark = () => (
    <AgentLoader
      size={DISCLOSURE_LEADING_SLOT}
      nudgeY={0}
      state={loaderState}
      onSettled={onMarkSettled}
    />
  );
  const activeTitle = computed(() =>
    props.waiting?.()
      ? tr('Waiting for your response')
      : !props.expanded()
        ? (props.doing?.() ?? tr('Working…'))
        : tr('Working…'),
  );
  const stableDoing = stableActivityTitle(activeTitle, () => marked() && !props.expanded(), 600);
  const displayTitle = () =>
    props.waiting?.() ? tr('Waiting for your response') : (props.recovery?.() ?? stableDoing());
  const elapsedLabel = () => {
    const time = turnElapsedMs(props.turn(), clock());
    return time !== null && time >= 1000 ? formatDuration(time) : null;
  };
  const label = () => {
    const turn = props.turn();
    if (running()) {
      const time = turnElapsedMs(turn, clock());
      if (props.waiting?.())
        return time !== null && time >= 1000
          ? `${tr('Waiting for your response')} · ${formatDuration(time)}`
          : tr('Waiting for your response');
      const recovery = props.recovery?.();
      if (recovery)
        return time !== null && time >= 1000 ? `${recovery} · ${formatDuration(time)}` : recovery;
      return time !== null && time >= 1000
        ? tr('Working for {duration}', { duration: formatDuration(time) })
        : tr('Working…');
    }
    const outcome = turnOutcome(turn);
    const time = duration(turn, clock());
    const status =
      outcome === 'aborted'
        ? time
          ? tr('Stopped after {duration}', { duration: time })
          : tr('Stopped')
        : time
          ? tr('Worked for {duration}', { duration: time })
          : '';
    const baseCounts =
      platform.idiom !== 'terminal' && props.canFold()
        ? turn.foldedWork
          ? activityCountLabel(turn.foldedWork)
          : activityCounts(props.groups(), props.row)
        : '';
    const standaloneRec =
      !baseCounts && platform.idiom !== 'terminal' && props.canFold()
        ? props.groups().find((group) => group.recommendations)?.recommendations
        : undefined;
    const counts = baseCounts || (standaloneRec ? recommendationSummary(standaloneRec) : '');
    const currentUsage = usage();
    const showTokens = !props.hideCollapsedUsage || props.expanded() || !props.canFold();
    const tokens =
      currentUsage && showTokens
        ? executorUsageSummary(currentUsage, props.expanded() || !props.canFold())
        : '';
    return (
      [status, counts, tokens].filter(Boolean).join(' · ') ||
      (outcome === 'failed' ? tr('Turn work details') : tr('Completed'))
    );
  };
  const choose = (action: { turnKey: string; open: boolean }) => {
    if (props.turn().turnKey === action.turnKey && props.canFold()) props.toggle(action.open);
  };
  const liveDesktop = computed(() => platform.idiom !== 'terminal' && running());
  let wasLive = untracked(liveDesktop);
  effect(() => {
    if (wasLive && !liveDesktop()) animateDisclosure();
    wasLive = liveDesktop();
  });
  const peek = computed(() =>
    liveDesktop() && !props.expanded() ? turnThought(props.groups(), props.row) : null,
  );
  const peeked = computed(() => peek() !== null);
  const hasMergedHeader = () => props.mergedHeader?.() !== undefined;
  const mergedHighlighted = () =>
    hasMergedHeader() && !props.expanded() && Boolean(props.mergedHeader?.()?.highlighted?.());
  const inlineSummaryEmphasized = () =>
    resolveInlineSummaryEmphasis({
      expanded: props.expanded(),
      running: running(),
      settling: marked(),
      outcome: turnOutcome(props.turn()),
      touchOrTerminal: platform.idiom === 'terminal' || isTouchIdiom(),
    }) === 'emphasized';
  const showImages = () =>
    Boolean(props.images && !props.expanded() && props.images.refs().length > 0);
  const showToc = () => (props.hasToc ? props.hasToc() : props.toc !== undefined);
  const hasTrailing = () =>
    showImages() || Boolean(props.onOpenTrajectory && props.expanded()) || showToc();
  const renderTrailingItems = (iconOnly: () => boolean) => (
    <>
      <If when={showImages()}>
        <ToolImageStrip
          sessionId={props.images!.sessionId}
          through={props.images!.through}
          images={props.images!.refs}
          total={props.images!.total}
          all={props.images!.all}
        />
      </If>
      <If when={Boolean(props.onOpenTrajectory && props.expanded())}>
        <TrajectoryLinkButton onPress={() => props.onOpenTrajectory?.()} iconOnly={iconOnly} />
      </If>
      {typeof props.toc === 'function' ? props.toc({ iconOnly }) : props.toc}
    </>
  );
  const standaloneIconOnly = () => showImages() || windowSize().width < 560;
  return (
    // On the desktop the message above ends in its own action row: that row is the gap.
    // Open, the summary heads its work, as close to it as the work's own rows are.
    <View
      class={
        hasMergedHeader() && !reduceMotion()
          ? `transition-colors duration-${useResolvedTheme().motion.release} ease-[cubic-bezier(${useResolvedTheme().motion.easeCurve.join(',')})]`
          : undefined
      }
      style={{
        marginTop: platform.idiom === 'terminal' ? 8 : 0,
        paddingBottom: mergedHighlighted() ? 6 : 0,
        marginBottom: mergedHighlighted()
          ? 0
          : hasMergedHeader()
            ? props.expanded()
              ? 4
              : 6
            : platform.idiom === 'terminal' || props.expanded() || props.joinsNext
              ? 0
              : 8,
        borderTopLeftRadius: mergedHighlighted()
          ? resolveThemeNominalRadius(useResolvedTheme(), 12)
          : 0,
        borderTopRightRadius: mergedHighlighted()
          ? resolveThemeNominalRadius(useResolvedTheme(), 12)
          : 0,
        backgroundColor: mergedHighlighted()
          ? layeredSelected(useResolvedTheme().surfaces.sheet.background)
          : undefined,
      }}
    >
      <If
        when={hasMergedHeader()}
        else={
          <Disclosure
            label={tr('Turn work details')}
            open={props.expanded()}
            foldable={props.canFold()}
            reserveChevron={platform.idiom !== 'terminal'}
            mark={marked() ? renderTurnMark : undefined}
            terminalInset={
              resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).paddingHorizontal
            }
            onPress={inputAction(choose, {
              turnKey: props.turn().turnKey,
              open: !props.expanded(),
            })}
            trailing={
              <If when={hasTrailing()}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    flexShrink: 0,
                    maxWidth: '48%',
                  }}
                >
                  {renderTrailingItems(standaloneIconOnly)}
                </View>
              </If>
            }
          >
            <SummaryStatusContent
              expanded={props.expanded}
              canFold={props.canFold}
              running={running}
              failed={() => turnOutcome(props.turn()) === 'failed'}
              loaderState={loaderState}
              displayTitle={displayTitle}
              liveMeta={elapsedLabel}
              label={label}
            />
          </Disclosure>
        }
      >
        <BakaReplyHeader
          timestamp={() => props.mergedHeader?.()?.timestamp() ?? ''}
          timestampTooltip={() => props.mergedHeader?.()?.timestampTooltip()}
          paneWidth={() => props.mergedHeader?.()?.paneWidth?.() ?? 0}
          inlineSummary={() => (
            <InlineSummaryTrigger
              accessibilityLabel={tr('Turn work details')}
              expanded={props.expanded}
              canFold={props.canFold}
              running={running}
              marked={marked}
              failed={() => turnOutcome(props.turn()) === 'failed'}
              emphasized={inlineSummaryEmphasized}
              loaderState={loaderState}
              onMarkSettled={onMarkSettled}
              displayTitle={displayTitle}
              liveMeta={elapsedLabel}
              label={label}
              onPress={inputAction(choose, {
                turnKey: props.turn().turnKey,
                open: !props.expanded(),
              })}
            />
          )}
          showTrailing={hasTrailing}
          trailing={({ iconOnly }) => renderTrailingItems(() => showImages() || iconOnly())}
        />
      </If>
      <If when={peeked()}>
        <ThinkingPeek text={() => peek() ?? ''} />
      </If>
    </View>
  );
}

export function QuietRunSummary(props: {
  joinsNext?: boolean;
  groupKey: string;
  turns: () => readonly TurnPresentation[];
  groupsForTurn: (turnKey: string) => readonly ProcessGroup[];
  row(id: string): Row | undefined;
  activePlaceholder?: () => boolean;
  expanded: () => boolean;
  doing?: () => string | null;
  waiting?: () => boolean;
  recovery?: () => string | null;
  loaderState?: () => AgentLoaderState;
  toggle(open: boolean): void;
  onOpenTrajectory(): void;
}) {
  const isActive = computed(
    () =>
      Boolean(props.activePlaceholder?.()) ||
      props.turns().some((turn) => turn.active && turnOutcome(turn) === null),
  );
  const clock = signal<number | undefined>(undefined);
  effect(() => {
    if (!isActive()) return;
    clock.set(Date.now());
    const timer = setInterval(() => clock.set(Date.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  const stats = computed(() =>
    aggregateQuietRunStats({
      turns: props.turns().map((turn) => {
        const outcome = turnOutcome(turn);
        const turnRunning = turn.active && outcome === null;
        return {
          turnKey: turn.turnKey,
          elapsedMs: turnElapsedMs(turn, turnRunning ? clock() : undefined),
          counts: countTurnActivity(turn, props.groupsForTurn(turn.turnKey), props.row),
          running: turnRunning,
          outcome,
        };
      }),
      activePlaceholder: Boolean(props.activePlaceholder?.()),
    }),
  );
  const running = () => stats().running;
  const liveLoaderState = computed<AgentLoaderState>(() => {
    if (props.loaderState) return props.loaderState();
    return props.waiting?.() ? 'waiting' : 'thinking';
  });
  const marked = signal(platform.idiom !== 'terminal' && untracked(running));
  const loaderState = signal<AgentLoaderState>(untracked(liveLoaderState));
  let clearTerminalTimer: ReturnType<typeof setTimeout> | null = null;
  const clearTerminal = () => {
    if (clearTerminalTimer !== null) {
      clearTimeout(clearTerminalTimer);
      clearTerminalTimer = null;
    }
  };
  const onMarkSettled = () => {
    if (untracked(running)) return;
    clearTerminal();
    clearTerminalTimer = setTimeout(() => {
      clearTerminalTimer = null;
      if (!untracked(running)) marked.set(false);
    }, LOADER_TOKENS.terminalHoldMs);
  };
  cleanup(clearTerminal);
  let prevRunning = untracked(running);
  effect(() => {
    if (platform.idiom === 'terminal') {
      clearTerminal();
      marked.set(false);
      prevRunning = running();
      return;
    }
    const nowRunning = running();
    if (nowRunning) {
      clearTerminal();
      loaderState.set(liveLoaderState());
      marked.set(true);
    } else if (prevRunning) {
      clearTerminal();
      if (stats().aborted) {
        marked.set(false);
      } else {
        loaderState.set(stats().failed ? 'error' : 'done');
        marked.set(true);
      }
    }
    prevRunning = nowRunning;
  });
  const renderMark = () => (
    <AgentLoader
      size={DISCLOSURE_LEADING_SLOT}
      nudgeY={0}
      state={loaderState}
      onSettled={onMarkSettled}
    />
  );
  const activeTitle = computed(() =>
    props.waiting?.()
      ? tr('Waiting for your response')
      : !props.expanded()
        ? (props.doing?.() ?? tr('Working…'))
        : tr('Working…'),
  );
  const stableDoing = stableActivityTitle(activeTitle, () => marked() && !props.expanded(), 600);
  const displayTitle = () =>
    props.waiting?.() ? tr('Waiting for your response') : (props.recovery?.() ?? stableDoing());
  const summaryLabels = {
    backgroundWork: tr('Background work'),
    updatesCount: (count: number) => tr('turn.updates_count', { count }),
    toolsCount: (count: number) => tr('turn.tools_count', { count }),
    messagesCount: (count: number) => tr('turn.agent_messages_count', { count }),
    thoughtsCount: (count: number) => tr('turn.thoughts_count', { count }),
    formatDuration,
  };
  const liveMeta = () => formatQuietRunLiveMeta(stats(), summaryLabels);
  const label = () => {
    if (running()) {
      const head = props.waiting?.()
        ? tr('Waiting for your response')
        : (props.recovery?.() ?? props.doing?.() ?? tr('Working…'));
      return [head, liveMeta()].filter(Boolean).join(' · ');
    }
    return formatQuietRunSummary(stats(), summaryLabels);
  };
  const choose = (action: { groupKey: string; open: boolean }) => {
    if (props.groupKey === action.groupKey) props.toggle(action.open);
  };
  const liveDesktop = computed(() => platform.idiom !== 'terminal' && running());
  let wasLive = untracked(liveDesktop);
  effect(() => {
    if (wasLive && !liveDesktop()) animateDisclosure();
    wasLive = liveDesktop();
  });
  return (
    <View
      style={{
        marginTop: platform.idiom === 'terminal' ? 8 : 0,
        marginBottom: platform.idiom === 'terminal' || props.expanded() || props.joinsNext ? 0 : 8,
      }}
    >
      <Disclosure
        label={tr('Background work')}
        open={props.expanded()}
        foldable
        reserveChevron={platform.idiom !== 'terminal'}
        mark={marked() ? renderMark : undefined}
        terminalInset={
          resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).paddingHorizontal
        }
        onPress={inputAction(choose, {
          groupKey: props.groupKey,
          open: !props.expanded(),
        })}
        trailing={
          <If when={props.expanded()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                flexShrink: 0,
                maxWidth: '48%',
              }}
            >
              <TrajectoryLinkButton
                onPress={props.onOpenTrajectory}
                iconOnly={() => windowSize().width < 560}
              />
            </View>
          </If>
        }
      >
        <SummaryStatusContent
          expanded={props.expanded}
          canFold={() => true}
          running={running}
          failed={() => stats().failed}
          loaderState={loaderState}
          displayTitle={displayTitle}
          liveMeta={() => liveMeta() || null}
          label={label}
        />
      </Disclosure>
    </View>
  );
}

export function QuietTurnRow(props: {
  turn: () => TurnPresentation;
  groups: () => readonly ProcessGroup[];
  row(id: string): Row | undefined;
  index: () => number;
  total: () => number;
  replied: () => boolean;
  running: () => boolean;
  doing?: () => string | null;
  expanded: () => boolean;
  canFold: () => boolean;
  toggle(open: boolean): void;
}) {
  const clock = signal<number | undefined>(undefined);
  effect(() => {
    if (!props.running()) return;
    clock.set(Date.now());
    const timer = setInterval(() => clock.set(Date.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  const label = () => {
    const turn = props.turn();
    const isRunning = props.running();
    const usage =
      !isRunning && turn.finalOutputIds.length === 0 ? turn.timing?.executorUsage : null;
    return formatQuietTurnLabel(
      {
        index: props.index(),
        replied: props.replied(),
        running: isRunning,
        doing: props.doing?.(),
        elapsedMs: turnElapsedMs(turn, isRunning ? clock() : undefined),
        counts: countTurnActivity(turn, props.groups(), props.row),
        expanded: props.expanded(),
        usageSummary: usage ? executorUsageSummary(usage, true) : undefined,
      },
      {
        stepIndex: (index) => tr('turn.quiet_step_index', { index }),
        replied: tr('Replied'),
        working: tr('Working…'),
        toolsCount: (count) => tr('turn.tools_count', { count }),
        messagesCount: (count) => tr('turn.agent_messages_count', { count }),
        thoughtsCount: (count) => tr('turn.thoughts_count', { count }),
        formatDuration,
      },
    );
  };
  const choose = (action: { turnKey: string; open: boolean }) => {
    if (props.turn().turnKey === action.turnKey && props.canFold()) props.toggle(action.open);
  };
  return (
    <View
      style={{
        ...quietRunNestedIndent(),
        paddingBottom: props.index() === props.total() - 1 && !props.expanded() ? 4 : 0,
      }}
    >
      <Disclosure
        label={label()}
        open={props.expanded()}
        foldable={props.canFold()}
        reserveChevron={platform.idiom !== 'terminal'}
        terminalInset={
          resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).paddingHorizontal
        }
        onPress={inputAction(choose, {
          turnKey: props.turn().turnKey,
          open: !props.expanded(),
        })}
      >
        <Text
          style={[
            {
              ...resolveSecondaryTextStyle(useResolvedTheme()),
              color:
                turnOutcome(props.turn()) === 'failed'
                  ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').danger
                  : props.running()
                    ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary
                    : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted,
              fontVariant: ['tabular-nums'],
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {label()}
        </Text>
      </Disclosure>
    </View>
  );
}

function stableActivityTitle(desiredTitle: () => string, active: () => boolean, dwell = 150) {
  let presentedTitle = desiredTitle();
  let presentedAt = Date.now();
  const stableTitle = signal(presentedTitle);
  effect(() => {
    const desired = desiredTitle();
    if (desired === presentedTitle) return;
    const remaining = active() ? dwell - (Date.now() - presentedAt) : 0;
    const commit = () => {
      presentedTitle = desiredTitle();
      presentedAt = Date.now();
      stableTitle.set(presentedTitle);
    };
    if (remaining <= 0) commit();
    else {
      const timer = setTimeout(commit, remaining);
      cleanup(() => clearTimeout(timer));
    }
  });
  return stableTitle;
}

function ActivityEdgeFade(props: { bottom?: boolean }) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={{
        position: 'absolute',
        left: -8,
        right: 0,
        top: props.bottom ? undefined : 0,
        bottom: props.bottom ? 0 : undefined,
        height: activityEdgeFadeHeight,
        pointerEvents: 'none',
      }}
      draw={(cx, size) => {
        const panel = useResolvedTheme().surfaces.panel.background;
        const fade = cx.createLinearGradient(0, 0, 0, size.height);
        const clear = `${panel}00`;
        fade.addColorStop(0, props.bottom ? clear : panel);
        fade.addColorStop(1, props.bottom ? panel : clear);
        cx.fillStyle = fade;
        cx.fillRect(0, 0, size.width, size.height);
      }}
    />
  );
}

export type ActivityPage = 'before' | 'after' | 'start' | 'end';

function ActivityLog(props: {
  group: () => ProcessGroup;
  toolProgress(id: string): ToolActivity['phase'] | null;
  row(id: string): Row | undefined;
  rowState(id: string): MessageViewState;
  state: GroupViewState;
  sessionId: string;
  through: () => number;
  viewport: () => { width: number; height: number };
  previewImage(image: ImagePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  senders?: MessageSenders;
  inspectTool?(key: string): void;
  pageSteps?(direction: ActivityPage): void;
  hasMoreAfter?(): boolean;
  userScroll(): void;
  reading(away: boolean): void;
  resumed(): void;
  /** Whether the activity list is scrolled to its end, following or not. */
  settled?(atEnd: boolean): void;
  bindSearch?(rowId: string): BindSearchHighlight;
  highlightPreview?: PreviewSearchHighlighter;
}) {
  const state = props.state;
  const lease = ++state.lease;
  const initial = signal<{ y: number } | null>(null);
  const measurements = signal(0);
  const fadeTop = signal(false);
  const fadeBottom = signal(false);
  const error = createText();
  const opening = state.opening;
  state.opening = undefined;
  let ownList: ListRef | undefined;
  let scrollInput: 'idle' | 'pending' | 'dragging' = 'idle';
  let nearStart = true;
  let nearEnd = false;
  let atEnd = false;
  let lastOffset = 0;
  let alive = true;
  const resumeFollowing = () => {
    if (props.group().closed) return;
    const resuming = !state.following();
    state.following.set(true);
    props.reading(false);
    if (resuming) {
      // Replace the native reading pin captured while following was paused.
      ownList?.scrollToEnd({ animated: false });
      props.resumed();
    }
  };
  cleanup(() => {
    alive = false;
    if (state.list === ownList) {
      state.list = undefined;
      state.visibleRows.set(new Set());
    }
  });
  // Native cell measurements fit short groups. Unmeasured cells start at the
  // one-line row minimum; text length never acts as a layout authority.
  const bodyMaxHeight = () => {
    const chrome =
      groupHeaderHeight() +
      panelStyle.gap +
      panelStyle.marginTop +
      panelStyle.marginBottom +
      2 * (panelStyle.padding + panelStyle.borderWidth);
    const viewportHeight = props.viewport().height;
    const available = Math.max(16, Math.min(windowSize().height / 2, viewportHeight - chrome));
    return platform.idiom === 'terminal' ? Math.floor(available / 16) * 16 : available;
  };
  const bodyHeight = () => {
    measurements();
    const viewport = props.viewport();
    const maximum = bodyMaxHeight();
    const ids = props.group().rowIds;
    let height = 0;
    for (const id of ids) {
      const row = state.measured.get(id);
      height +=
        row?.width === viewport.width
          ? row.height
          : resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).minHeight +
            (id === ids.at(-1) ? 0 : memberGap);
      if (height >= maximum) return maximum;
    }
    return Math.min(maximum, Math.max(16, height));
  };
  // Read before binding: the new List's first layout writes its scroll gauge.
  if (opening || state.following()) initial.set({ y: 0 });
  else
    void state.offset
      .getValue()
      .then((y) => {
        if (alive && lease === state.lease) {
          // Mount-owned tool loaders read again. Their temporary loading view
          // cannot restore an offset from a previous, much taller source body.
          const reloading = props
            .group()
            .rowIds.some((id) => props.row(id)?.tool && props.rowState(id).expanded());
          if (reloading) state.following.set(false);
          initial.set({ y: reloading ? 0 : y });
        }
      })
      .catch((reason) => {
        if (alive) error.set(errorText(reason, 'Could not load the execution timeline.'));
      });
  return (
    <View style={{ height: bodyHeight() }}>
      <If when={initial()}>
        <List
          accessibilityLabel={tr('Turn activity')}
          each={props.group().rowIds}
          onViewableItemsChange={(event) => {
            if (alive && lease === state.lease)
              state.visibleRows.set(new Set(event.viewableItems.map((item) => item.item)));
          }}
          estimatedItemSize={
            resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).minHeight + memberGap
          }
          scrollValue={state.offset}
          contentOffset={initial()!}
          maintainVisibleContentPosition={
            state.following() ? { autoscrollToBottomThreshold: activityFollowThreshold() } : {}
          }
          scrollbar={true}
          onScrollDragStart={() => {
            if (!alive || lease !== state.lease) return;
            scrollInput = 'dragging';
            props.userScroll();
          }}
          onScrollEnd={({ offset }) => {
            if (alive && lease === state.lease && scrollInput !== 'idle')
              scrollInput = offset.y === lastOffset ? 'idle' : 'pending';
          }}
          onScrollIntent={({ intent, delta }) => {
            if (!alive || lease !== state.lease) return;
            if (scrollInput !== 'dragging') scrollInput = 'pending';
            props.userScroll();
            if (intent === 'start' || intent === 'end') props.pageSteps?.(intent);
            else if ((delta ?? 0) < 0 && nearStart) props.pageSteps?.('before');
            else if ((delta ?? 0) > 0 && nearEnd) props.pageSteps?.('after');
            if (intent === 'end' || (nearEnd && (delta ?? 0) > 0 && !props.hasMoreAfter?.()))
              resumeFollowing();
          }}
          onScroll={(event) => {
            if (!alive || lease !== state.lease) return;
            const movement = event.delta.y;
            lastOffset = event.offset.y;
            const end = Math.max(0, event.contentSize.height - event.size.height);
            const distance = end - lastOffset;
            if (platform.idiom !== 'terminal') {
              fadeTop.set(end > 1 && lastOffset > 1);
              fadeBottom.set(end > 1 && distance > 1);
            }
            if (end <= 1) props.pageSteps?.(props.group().closed ? 'after' : 'before');
            const moreAfter = props.hasMoreAfter?.() ?? false;
            nearStart = lastOffset <= activityFollowThreshold();
            nearEnd = distance <= activityFollowThreshold();
            atEnd = distance <= 1 && !moreAfter;
            props.settled?.(atEnd);
            // Reflow and restoring a saved offset also report scroll geometry.
            if (movement === 0 || scrollInput === 'idle') return;
            if (scrollInput === 'pending') scrollInput = 'idle';
            if (movement < 0 && lastOffset <= event.size.height) props.pageSteps?.('before');
            if (movement > 0 && distance <= event.size.height) props.pageSteps?.('after');
            if (movement > 0 && nearEnd && !moreAfter) resumeFollowing();
            else if (movement < 0 && !nearEnd) {
              state.following.set(false);
              props.reading(true);
            }
          }}
          contentStyle={{ paddingLeft: platform.idiom === 'terminal' ? 0 : 8, paddingRight: 8 }}
          ref={(node) => {
            ownList = node;
            state.list = node;
            if (state.revealRow) {
              const index = props.group().rowIds.indexOf(state.revealRow);
              if (index >= 0) node.scrollToIndex({ index, viewPosition: 0, animated: false });
              state.revealRow = undefined;
            } else if (opening === 'bottom' || (opening === undefined && state.following()))
              node.scrollToEnd({ animated: false });
            else if (opening === 'top') node.scrollToOffset({ offset: 0, animated: false });
            if (state.requestFocus) {
              state.requestFocus = false;
              node.focus();
            }
          }}
          style={{ height: bodyHeight(), marginLeft: platform.idiom === 'terminal' ? 0 : -8 }}
        >
          {(ownedId) => {
            const currentRow = () => props.row(ownedId());
            const ownRow = signal<ViewRef | null>(null);
            effect(() => {
              const node = ownRow();
              const rowId = ownedId();
              if (!node) return;
              state.rowNodes.set(rowId, node);
              cleanup(() => {
                if (state.rowNodes.get(rowId) === node) state.rowNodes.delete(rowId);
              });
            });
            return (
              <If when={currentRow()} else={<View />}>
                {(row) => (
                  <View
                    ref={(node) => {
                      ownRow.set(node);
                    }}
                    style={{
                      paddingBottom: props.group().rowIds.at(-1) === ownedId() ? 0 : memberGap,
                    }}
                    onLayout={({ bounds: frame }) => {
                      const rowId = ownedId();
                      if (!alive || lease !== state.lease || !props.group().rowIds.includes(rowId))
                        return;
                      const width = props.viewport().width;
                      const old = state.measured.get(rowId);
                      if (
                        frame.size.height > 0 &&
                        (!old || old.width !== width || old.height !== frame.size.height)
                      ) {
                        state.measured.set(rowId, { width, height: frame.size.height });
                        measurements.set(measurements() + 1);
                      }
                    }}
                  >
                    <MessageRow
                      item={row}
                      ownerKey={ownedId}
                      bindSearch={props.bindSearch?.(ownedId())}
                      highlightPreview={props.highlightPreview}
                      viewState={props.rowState(ownedId())}
                      toolMaxHeight={bodyMaxHeight}
                      toolProgress={props.toolProgress}
                      inspectTool={props.inspectTool}
                      onToolReading={(key) => {
                        if (
                          !alive ||
                          lease !== state.lease ||
                          key !== ownedId() ||
                          !props.group().rowIds.includes(key) ||
                          !props.rowState(key).expanded()
                        )
                          return;
                        scrollInput = 'idle';
                        state.following.set(false);
                        props.reading(true);
                      }}
                      sessionId={props.sessionId}
                      through={props.through}
                      previewImage={props.previewImage}
                      previewTerminal={props.previewTerminal}
                      openLink={props.openLink}
                      senders={props.senders}
                      userScroll={props.userScroll}
                    />
                  </View>
                )}
              </If>
            );
          }}
        </List>
        <If when={fadeTop()}>
          <ActivityEdgeFade />
        </If>
        <If when={fadeBottom()}>
          <ActivityEdgeFade bottom />
        </If>
      </If>
      <If when={error()}>
        <Text
          style={{
            color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').danger,
          }}
        >
          {error()}
        </Text>
      </If>
    </View>
  );
}

type TurnPanelProps = {
  revealTerminalGroup?(): void;
  group: () => ProcessGroup;
  toolProgress(id: string): ToolActivity['phase'] | null;
  turn: () => TurnPresentation;
  toolActivity: () => ToolActivity | undefined;
  /** The group's tools whose calls are still streaming in, without a row of their own yet. */
  liveTools: () => readonly ToolActivity[];
  state: GroupViewState;
  row(id: string): Row | undefined;
  rowState(id: string): MessageViewState;
  sessionId: string;
  through: () => number;
  viewport: () => { width: number; height: number };
  activity: () => LiveActivity;
  previewImage(image: ImagePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  senders?: MessageSenders;
  inspectTool?(key: string): void;
  pageSteps?(direction: ActivityPage): void;
  hasMoreAfter?(): boolean;
  userScroll(): void;
  reading(away: boolean): void;
  resumed(): void;
  settled?(atEnd: boolean): void;
  nested?: boolean;
  bindSearch?(rowId: string): BindSearchHighlight;
  highlightPreview?: PreviewSearchHighlighter;
};

type TurnRecommendations = NonNullable<Row['recommendations']>;

function recommendationSummary(recommendations: TurnRecommendations): string {
  const toolCount = recommendations.tools?.length ?? 0;
  const skillCount = recommendations.skills?.length ?? 0;
  if (toolCount > 0 && skillCount > 0) {
    return tr('Recommended {tools}, {skills}', {
      tools: tr('turn.tools_count', { count: toolCount }),
      skills: tr('turn.skills_count', { count: skillCount }),
    });
  }
  if (toolCount > 0) {
    return tr('turn.recommended_tools_count', { count: toolCount });
  }
  return tr('turn.recommended_skills_count', { count: skillCount });
}

const recommendationCardOutset = 8;
const recommendationCardPadding = () => ({
  top: 12,
  right: 12 + recommendationCardOutset,
  bottom: 12,
  left: resolveDisclosureContentInset(useResolvedTheme(), 0) + recommendationCardOutset,
});

function RecommendationDetails(props: { recommendations(): TurnRecommendations }) {
  const tools = () => props.recommendations().tools ?? [];
  const skills = () => props.recommendations().skills ?? [];
  return (
    <View
      selectable
      style={
        !useResolvedTheme().terminal
          ? (() => {
              const t = useResolvedTheme();
              const pad = recommendationCardPadding();
              const lw = t.geometry.lineWidth;
              return {
                ...resolveSheetStyle(t, { radius: 12 }),
                marginHorizontal: -recommendationCardOutset,
                paddingTop: pad.top - lw,
                paddingRight: pad.right - lw,
                paddingBottom: pad.bottom - lw,
                paddingLeft: pad.left - lw,
                gap: 8,
              };
            })()
          : {
              paddingLeft:
                resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() })
                  .paddingHorizontal + 2,
              paddingVertical: 6,
              gap: 8,
            }
      }
    >
      <If when={tools().length > 0}>
        <View style={{ gap: 4 }}>
          <Text
            style={{
              ...resolveSecondaryTextStyle(useResolvedTheme()),
              color: useResolvedTheme().colors.muted,
            }}
          >
            {tr('Tools')}
          </Text>
          <Text
            style={{
              fontFamily: 'monospace',
              fontSize: FONT_SIZES.small,
              lineHeight: 18,
              color: useResolvedTheme().colors.text,
            }}
          >
            {tools().join(', ')}
          </Text>
        </View>
      </If>
      <If when={skills().length > 0}>
        <View style={{ gap: 4 }}>
          <Text
            style={{
              ...resolveSecondaryTextStyle(useResolvedTheme()),
              color: useResolvedTheme().colors.muted,
            }}
          >
            {tr('Skills')}
          </Text>
          <Each of={skills()} key={(item) => item.reference}>
            {(item) => (
              <View
                style={{ flexDirection: 'row', alignItems: 'baseline', gap: 6, flexWrap: 'wrap' }}
              >
                <Text
                  style={{
                    fontFamily: 'monospace',
                    fontSize: FONT_SIZES.small,
                    lineHeight: 18,
                    color: useResolvedTheme().colors.text,
                  }}
                >
                  {item().name}
                </Text>
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                    color: useResolvedTheme().colors.muted,
                  }}
                >
                  {item().reference}
                </Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function RecommendationCard(props: {
  recommendations(): TurnRecommendations;
  open: Signal<boolean>;
}) {
  const title = () => recommendationSummary(props.recommendations());
  const toggle = () => {
    animateDisclosure();
    props.open.set(!props.open());
  };
  return (
    <View style={{ width: '100%', minWidth: 0, gap: 8, marginBottom: props.open() ? 6 : 0 }}>
      <Disclosure
        label={title()}
        icon="cpu"
        open={props.open()}
        foldable
        terminalInset={
          resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }).paddingHorizontal
        }
        onPress={toggle}
      >
        <View
          style={{ flexDirection: 'row', alignItems: 'center', gap: 4, minWidth: 0, flexShrink: 1 }}
        >
          <Text
            style={[
              {
                ...resolveSecondaryTextStyle(useResolvedTheme()),
                minWidth: 0,
                flexShrink: 1,
                color: props.open()
                  ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').text
                  : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary,
              },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {title()}
          </Text>
          <If when={!useResolvedTheme().terminal}>
            <DisclosureChevron
              open={props.open()}
              size={12}
              color={resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted}
            />
          </If>
        </View>
      </Disclosure>
      <If when={props.open()}>
        <RecommendationDetails recommendations={props.recommendations} />
      </If>
    </View>
  );
}

type GroupHeaderModel = ReturnType<typeof createGroupHeaderModel>;

function createGroupHeaderModel(props: TurnPanelProps, desktop: boolean) {
  const plugins = viewRuntimeContext();
  const workingLabel = () => tr('Working…');
  const active = computed(() => {
    const turn = props.turn();
    // A group is closed while its tool runs and at work all the same.
    return (
      turn.active &&
      turnOutcome(turn) === null &&
      (!props.group().closed || props.toolActivity() !== undefined)
    );
  });
  const descriptiveCounts = computed(
    () =>
      (desktop ? activityVerbs(props.group(), props.row, plugins) : '') ||
      activityCounts([props.group()], props.row) ||
      (props.group().recommendations ? recommendationSummary(props.group().recommendations!) : ''),
  );
  const foldable = computed(
    () =>
      props.group().rowIds.length > 0 ||
      props.group().workRowId !== undefined ||
      props.group().recommendations !== undefined ||
      (desktop && props.liveTools().length > 0),
  );
  const desiredTitle = computed(() => {
    const counts = descriptiveCounts();
    if (!active()) return counts || tr('Process');
    return resolveActiveGroupTitle({
      group: props.group(),
      activity: props.activity(),
      tool: props.toolActivity(),
      row: props.row,
      desktop,
      fallbackTitle: desktop ? counts : undefined,
      labels: {
        waitingForUser: tr('Waiting for your response'),
        waitingToRetry: tr('Waiting to retry'),
        analyzing: tr('Analyzing the request'),
        working: workingLabel(),
        preparing: tr('Preparing tool'),
        running: tr('Running tool'),
        displayText,
        activityTitle: (value) => activityTitle(value, plugins),
      },
    });
  });
  return { plugins, workingLabel, active, foldable, desiredTitle };
}

export function TurnPanel(props: TurnPanelProps) {
  const desktop = platform.idiom !== 'terminal';
  const header = createGroupHeaderModel(props, desktop);
  // The group's latest thought, for as long as the group is at work and its
  // steps are folded. It stays while a tool runs after it, and after its row is
  // folded into the group's summary: a window that came and went with every
  // thought would move the conversation each time.
  const thought = computed(() =>
    props.state.open() || !header.active() ? null : groupThought(props.group(), props.row),
  );
  // The rows under the window glide to their places when it comes and goes.
  const hasSteps = computed(
    () =>
      props.group().rowIds.length > 0 ||
      props.group().workRowId !== undefined ||
      (desktop && props.liveTools().length > 0),
  );
  const recommendationOpen = signal(false);
  const groupKey = computed(() => props.group().key);
  let lastGroupKey = untracked(groupKey);
  let hadSteps = untracked(hasSteps);
  effect(() => {
    const nextGroupKey = groupKey();
    const nowHasSteps = hasSteps();
    if (nextGroupKey !== lastGroupKey) {
      lastGroupKey = nextGroupKey;
      hadSteps = nowHasSteps;
      untracked(() => recommendationOpen.set(false));
      return;
    }
    if (!hadSteps && nowHasSteps && props.state.open() && props.group().recommendations) {
      untracked(() => recommendationOpen.set(true));
    }
    hadSteps = nowHasSteps;
  });
  const windowed = computed(() => desktop && thought() !== null);
  let wasWindowed = untracked(windowed);
  effect(() => {
    if (windowed() !== wasWindowed) animateDisclosure();
    wasWindowed = windowed();
  });
  const suppressRedundantRow = computed(() =>
    shouldSuppressRedundantWorkingGroup({
      desktop,
      active: header.active(),
      open: props.state.open(),
      hasThoughtPeek: windowed(),
      hasLiveTools: props.liveTools().length > 0,
      hasRecommendations: props.group().recommendations !== undefined,
      foldable: header.foldable(),
      title: header.desiredTitle(),
      genericWorkingLabel: header.workingLabel(),
    }),
  );
  return (
    <If when={!suppressRedundantRow()}>
      <View
        style={
          props.nested
            ? {
                ...(desktop ? { ...panelStyle, gap: 0 } : panelStyle),
                marginBottom: 0,
                paddingBottom: panelStyle.marginBottom,
                ...quietRunNestedIndent(),
              }
            : desktop
              ? { ...panelStyle, gap: 0 }
              : panelStyle
        }
      >
        <GroupHeader {...props} header={header} />
        <If when={windowed()}>
          <ThinkingPeek text={() => thought() ?? ''} />
        </If>
        <If when={props.state.open()}>
          <View
            style={
              desktop
                ? {
                    marginLeft: 7,
                    paddingLeft: 16,
                    borderLeftWidth: 1,
                    borderColor: useResolvedTheme().colors.line,
                  }
                : {}
            }
          >
            <If when={props.group().recommendations}>
              <If
                when={hasSteps()}
                else={
                  <RecommendationDetails recommendations={() => props.group().recommendations!} />
                }
              >
                <RecommendationCard
                  recommendations={() => props.group().recommendations!}
                  open={recommendationOpen}
                />
              </If>
            </If>
            <If when={props.group().rowIds.length > 0}>
              <Each of={[props.group().key]} key={(groupKey) => groupKey}>
                {() => <ActivityLog {...props} />}
              </Each>
            </If>
            <If when={desktop}>
              <Each of={props.liveTools()} key={(tool: ToolActivity) => tool.toolUseId}>
                {(tool) => <LiveToolRow activity={tool} />}
              </Each>
            </If>
          </View>
        </If>
      </View>
    </If>
  );
}

const familyVerbs = {
  read: 'Read files',
  write: 'Edited files',
  edit: 'Edited files',
  patch: 'Edited files',
  glob: 'Searched files',
  grep: 'Searched files',
  execute: 'Ran commands',
  processRead: 'Ran commands',
  stdin: 'Ran commands',
  stop: 'Ran commands',
  fetch: 'Read web pages',
  webSearch: 'Searched the web',
} as const satisfies Partial<Record<NonNullable<ToolFamily>, string>>;

function stepVerb(kind: StepKind, plugins: ToolRendererLookup | null): string {
  if (kind.kind === 'thought') return tr('Thought');
  if (kind.kind === 'message') return tr('Agent messages');
  const family = cardFamily(kind.presentation);
  const verb = family ? familyVerbs[family as keyof typeof familyVerbs] : undefined;
  return (
    (verb ? tr(verb) : undefined) ??
    rendererTitle(kind.presentation, plugins) ??
    activityPresentation(kind.presentation)?.title() ??
    tr('Used tools')
  );
}

/** What a finished group did, one phrase per kind of step in the order they first came. */
function activityVerbs(
  group: ProcessGroup,
  row: (id: string) => Row | undefined,
  plugins: ToolRendererLookup | null,
): string {
  const work = groupWork(group, row);
  const ids = work ? group.rowIds.filter((id) => liveStepRow(row(id))) : group.rowIds;
  const kinds = [
    ...resolvedWorkKinds(work),
    ...ids.flatMap((id) => {
      const kind = stepKind(row(id));
      return kind ? [kind] : [];
    }),
  ];
  return [...new Set(kinds.map((kind) => stepVerb(kind, plugins)))].join(tr(', '));
}

function GroupHeader(props: TurnPanelProps & { header: GroupHeaderModel }) {
  const { active, desiredTitle, foldable, plugins } = props.header;
  const desktop = platform.idiom !== 'terminal';
  const clock = signal(Date.now());
  const hasDuration = computed(
    () => !desktop && active() && props.turn().timing?.startedAt != null,
  );
  effect(() => {
    if (!hasDuration()) return;
    const timer = setInterval(() => clock.set(Date.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  // On the desktop a title stays long enough to be read: one that is replaced
  // sooner is never shown, so the row does not flicker through every state.
  const stableTitle = stableActivityTitle(desiredTitle, active, desktop ? 600 : 150);
  const choose = (action: { sessionId: string; key: string; open: boolean }) => {
    if (action.sessionId !== props.sessionId || action.key !== props.group().key || !foldable())
      return;
    if (action.open) {
      props.state.opening = props.group().closed ? 'top' : 'bottom';
      props.state.following.set(!props.group().closed);
    }
    props.reading(action.open && props.group().closed);
    animateDisclosure();
    props.state.open.set(action.open);
    if (action.open) {
      props.pageSteps?.(props.group().closed ? 'start' : 'end');
      props.revealTerminalGroup?.();
    }
  };
  // A group wears the icon of its latest tool. The Maka mark is the turn's, on
  // the row above the groups, and thoughts have no icon of their own: one icon
  // down every row would be read as a pattern, not as what each group did.
  const icon = () => {
    const presentation = groupLatestToolPresentation(props.group(), props.row);
    if (presentation !== undefined) return activityIcon(presentation, plugins);
    if (
      props.group().recommendations !== undefined &&
      props.group().rowIds.length === 0 &&
      props.group().workRowId === undefined
    ) {
      return 'cpu';
    }
    if (groupHasAgentMessages(props.group(), props.row)) {
      return 'conversation';
    }
    return undefined;
  };
  if (desktop)
    return (
      <Disclosure
        label={tr('Process group')}
        open={props.state.open()}
        foldable={foldable()}
        icon={icon()}
        iconOffsetY={icon() === 'conversation' ? 2 : undefined}
        leading="blank"
        onPress={inputAction(choose, {
          sessionId: props.sessionId,
          key: props.group().key,
          open: !props.state.open(),
        })}
      >
        <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', gap: 4 }}>
          <FadingText
            text={active() ? stableTitle() : desiredTitle()}
            style={resolveSecondaryTextStyle(useResolvedTheme())}
            color={
              active()
                ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary
                : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted
            }
          />
          <If when={foldable()}>
            <DisclosureChevron
              open={props.state.open()}
              size={12}
              color={resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted}
            />
          </If>
        </View>
      </Disclosure>
    );
  return (
    <Disclosure
      label={tr('Process group')}
      open={props.state.open()}
      foldable={foldable()}
      onPress={inputAction(choose, {
        sessionId: props.sessionId,
        key: props.group().key,
        open: !props.state.open(),
      })}
    >
      <If when={active()}>
        <AgentLoader
          size={16}
          state={() => {
            const live = props.activity();
            if (live.kind === 'waiting_for_user') return 'waiting';
            if (live.kind === 'retrying') return 'thinking';
            return props.toolActivity() ? 'working' : 'thinking';
          }}
        />
      </If>
      <Text
        style={[
          {
            ...resolveDisclosureTitleStyle(useResolvedTheme()),
            color: active()
              ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary
              : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted,
          },
          { numberOfLines: 1, textOverflow: 'ellipsis' },
        ]}
      >
        {active() ? stableTitle() : desiredTitle()}
      </Text>
      <If when={active()}>
        <Text
          style={{
            ...resolveSecondaryTextStyle(useResolvedTheme()),
            color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted,
            fontVariant: ['tabular-nums'],
          }}
        >
          {duration(props.turn(), clock())}
        </Text>
      </If>
    </Disclosure>
  );
}
