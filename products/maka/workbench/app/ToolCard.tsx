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

import { tr } from './locale';
import { formatDuration } from './duration';
import {
  cleanup,
  computed,
  effect,
  inputAction,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type ViewRef,
} from 'nsh';
import type { HistoryTool } from '../../../../packages/plugin-sdk/src/index.js';
import type { Row } from './history';
import type { MessageSenders } from './messageSenders';
import type { ImagePreview } from './ImageThumbnail';
import { ToolImage, ToolImageStrip, toolImages } from './ToolImage';
import {
  createToolSource,
  OriginalToolSource,
  ToolFieldDivider,
  type ToolSourceRef,
  type ToolSource,
} from './ToolSource';
import {
  cardFamily,
  manageMemoryKey,
  processFamily,
  providerSearchKey,
  runtimeSnapshotKey,
  videoViewKey,
  processResourceRef,
  record,
  toolArguments,
  toolResult,
  type ToolProjection,
} from './toolCards';
import {
  activityFailure,
  activityIcon,
  activityPresentation,
  activityProjection,
  activityTitle,
  resolveToolPresentation,
} from './toolActivityPresentation';
import { ToolReader } from './ToolReader';
import { MemoryToolCard } from './MemoryToolCard';
import { ProviderSearchCard } from './ProviderSearchCard';
import { RuntimeSnapshotHeaderSummary, RuntimeSnapshotToolCard } from './RuntimeSnapshotToolCard';
import { VideoViewCard } from './VideoViewCard';
import { Presence } from 'nsh/base';
import {
  Button,
  DisclosureChevron,
  IconButton,
  Tooltip,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisclosureContentInset,
  resolveDisclosureTitleStyle,
  resolveInteractiveSurfaceTextColors,
  resolveSecondaryTextStyle,
  resolveSheetStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Disclosure, IconSwap } from './Disclosure';
import { delayed } from './delayed';
import { AgentLoader, LOADING_DELAY_MS, LoadingIndicator, ShimmerText } from './Loading';
import { toolActivitySummary, type ToolActivity } from './toolActivity';
import { Icon } from './Icon';
import { viewRuntimeContext } from './plugins/viewContext';
import { PluginView } from './plugins/PluginView';
import { useHost } from './host';

const detailsGap = 8;
/**
 * The desktop card spans its row as the row's hover fill and trailing actions
 * do, past the icon lane on both sides, so the two line up. Its text keeps the
 * text lane.
 */
const cardOutset = 8;
const cardPadding = () => ({
  top: 12,
  right: 12 + cardOutset,
  bottom: 12,
  left: resolveDisclosureContentInset(useResolvedTheme(), 0) + cardOutset,
});
/** A sheet; its padding gives back the line's width so the text stays on its lane. */
const cardStyle = () => {
  const theme = useResolvedTheme();
  const padding = cardPadding();
  const lw = theme.geometry.lineWidth;
  return {
    ...resolveSheetStyle(theme, { radius: 12 }),
    marginHorizontal: -cardOutset,
    paddingTop: padding.top - lw,
    paddingRight: padding.right - lw,
    paddingBottom: padding.bottom - lw,
    paddingLeft: padding.left - lw,
  };
};

type StatusKind =
  | 'recorded'
  | 'success'
  | 'error'
  | 'unknown'
  | 'rejected'
  | 'stopped'
  | 'dispatched'
  | 'pending'
  | 'preparing'
  | 'running';

const statusIcons = {
  error: 'statusError',
  unknown: 'statusUnknown',
  rejected: 'statusError',
  stopped: 'statusStopped',
  dispatched: 'statusDispatched',
  pending: 'statusPending',
} as const;

/** The row's trailing state lane: empty while the tool is healthy. */
function Status(props: { label: string; kind?: StatusKind }) {
  const active = () => props.kind === 'preparing' || props.kind === 'running';
  const silent = () => !props.kind || props.kind === 'success' || props.kind === 'recorded';
  // Only animate entry if mounted silent first; historical/remounted non-silent rows stay still.
  const animateEntry = signal(untracked(silent));
  effect(() => {
    if (silent()) animateEntry.set(true);
  });
  const theme = () => useResolvedTheme();
  const color = () => {
    const c = theme().colors;
    return props.kind === 'error'
      ? c.danger
      : props.kind === 'unknown' || props.kind === 'rejected'
        ? c.warning
        : c.muted;
  };
  return (
    <View
      accessible={!silent()}
      role={active() ? 'progressbar' : undefined}
      accessibilityLabel={props.label}
      tooltip={silent() ? undefined : <Tooltip content={props.label} />}
      style={{
        width: 20,
        height: 20,
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
    >
      <Presence
        when={!silent()}
        class={
          theme().terminal
            ? undefined
            : `transition-[opacity,transform] duration-${theme().motion.indicatorIn} ease-in-out motion-reduce:transition-none`
        }
        startingClass={theme().terminal || !animateEntry() ? undefined : 'opacity-0 scale-[0.75]'}
        endingClass={
          theme().terminal
            ? undefined
            : `opacity-0 scale-[0.75] duration-${theme().motion.indicatorOut}`
        }
      >
        <If
          when={active() || props.kind === 'error' || props.kind === 'rejected'}
          else={
            <IconSwap
              name={
                statusIcons[(props.kind as keyof typeof statusIcons) ?? 'pending'] ??
                'statusPending'
              }
              color={color()}
            />
          }
        >
          <AgentLoader
            state={() => (active() ? 'working' : 'error')}
            size={14}
            surface={() => theme().surfaces.panel.background}
            color={() => (active() ? theme().colors.text : color())}
            nudgeY={0}
          />
        </If>
      </Presence>
    </View>
  );
}

function reference(tool: HistoryTool, field: 'arguments' | 'result'): ToolSourceRef | null {
  const position = (field === 'arguments' ? tool.call : tool.result)?.position;
  return position
    ? {
        field,
        position,
        toolUseId: tool.toolUseId,
        name: tool.call?.name,
        origin: tool.call?.origin,
        presentation: tool.call ? tool.call.presentation : undefined,
        callPosition: tool.call?.position ?? null,
        resultPosition: tool.result?.position ?? null,
        key: JSON.stringify([field, tool.toolUseId, position, tool.call?.presentation ?? null]),
      }
    : null;
}

function ProcessOutcome(props: {
  reference: ToolSourceRef;
  sessionId: string;
  through: number;
  fallback(): { label: string; kind: StatusKind };
}) {
  const host = useHost();
  const status = createToolSource(host, props.reference, props.sessionId, props.through, [
    'value',
    'status',
  ]);
  return (
    <If
      when={status.complete() && !status.error()}
      else={<Status label={props.fallback().label} kind={props.fallback().kind} />}
    >
      <Each of={[status.content()]}>
        {(value) => {
          const phase = value();
          const settled = ['completed', 'failed', 'timed_out', 'cancelled'].includes(phase);
          const exit = settled
            ? createToolSource(host, props.reference, props.sessionId, props.through, [
                'value',
                'exitCode',
              ])
            : null;
          const code = () => exit?.json();
          const failed = () =>
            ['failed', 'timed_out', 'orphaned'].includes(phase) ||
            (typeof code() === 'number' && code() !== 0);
          const label = () => {
            if (phase === 'cancelled') return tr('Stopped');
            if (phase === 'orphaned') return tr('Unknown');
            if (failed()) return tr('Error');
            if (phase === 'completed') return tr('Completed');
            if (phase === 'starting') return tr('Preparing at capture');
            return phase === 'running' ? tr('Running at capture') : tr('Recorded');
          };
          return (
            <Status
              label={`${label()}${typeof code() === 'number' ? ` · ${tr('Exit {code}', { code: String(code()) })}` : ''}`}
              kind={
                phase === 'orphaned'
                  ? 'unknown'
                  : phase === 'cancelled'
                    ? 'stopped'
                    : failed()
                      ? 'error'
                      : phase === 'completed'
                        ? 'success'
                        : 'recorded'
              }
            />
          );
        }}
      </Each>
    </If>
  );
}

function Outcome(props: {
  reference: ToolSourceRef;
  sessionId: string;
  through: number;
  fallback(): { label: string; kind: StatusKind };
}) {
  const host = useHost();
  const kind = createToolSource(host, props.reference, props.sessionId, props.through, ['kind']);
  return (
    <If
      when={kind.complete() && !kind.error()}
      else={<Status label={props.fallback().label} kind={props.fallback().kind} />}
    >
      <If
        when={kind.content() === 'completed'}
        else={
          <Status
            label={kind.content() === 'failed' ? tr('Error') : props.fallback().label}
            kind={kind.content() === 'failed' ? 'error' : props.fallback().kind}
          />
        }
      >
        <ProcessOutcome
          reference={props.reference}
          sessionId={props.sessionId}
          through={props.through}
          fallback={props.fallback}
        />
      </If>
    </If>
  );
}

function Field(props: {
  reference: ToolSourceRef;
  sessionId: string;
  through: number;
  original(): boolean;
  userScroll(): void;
  tool(): HistoryTool;
  source?: ToolSource;
  writeResult?: ToolSource;
  readArgs?: ToolSource;
  separated?(): boolean;
  hasContent?(shown: boolean): void;
  senders?: MessageSenders;
  /** Called once a complete result is read, with whether its view shows a process's command. */
  showsCommand?(shown: boolean): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
}) {
  const host = useHost();
  const plugins = viewRuntimeContext()!;
  const source =
    props.source ?? createToolSource(host, props.reference, props.sessionId, props.through);
  const resolvedPresentation = resolveToolPresentation(source.original);
  const family = cardFamily(resolvedPresentation);
  const renderer = () => plugins.renderer(resolvedPresentation);
  const presentation = activityPresentation(resolvedPresentation);
  const value = computed(() => (source.format() === 'json' ? source.json() : source.content()));
  const terminalRef = () =>
    props.previewTerminal &&
    props.reference.field === 'result' &&
    props.reference.position.kind === 'live' &&
    family === 'execute' &&
    source.complete() &&
    !source.error()
      ? processResourceRef(value())
      : null;
  let terminalLink: ViewRef | undefined;
  cleanup(() => {
    terminalLink = undefined;
  });
  const projection = computed<ToolProjection | null>(() => {
    if (!source.complete() || source.error()) return null;
    const result = props.tool().result;
    if (props.reference.field === 'result' && result?.isError && (presentation || family)) {
      const failure = activityFailure(value());
      if (failure) return failure;
    }
    if (presentation) {
      const projected = activityProjection(presentation, props.reference.field, value(), {
        returned: result?.settlement === 'returned' && !result.isError,
        sessionTitle: (id) => props.senders?.session(id)?.title,
      });
      if (projected) return projected;
    }
    if (props.reference.field !== 'arguments') return toolResult(family, value());
    const target = props.tool().call?.externalTarget;
    switch (target?.kind) {
      case 'command':
        return {
          kind: 'sections',
          sections: [
            { label: tr('Requested command'), text: target.command, style: 'code' },
            ...(target.cwd ? [{ label: tr('Working directory'), text: target.cwd }] : []),
          ],
        };
      case 'file':
        return {
          kind: 'sections',
          sections: [{ label: tr('File'), text: target.path, style: 'code' }],
        };
      case 'search':
        return { kind: 'sections', sections: [{ label: tr('Search query'), text: target.query }] };
      default:
        const argument = toolArguments(family, value());
        if (
          argument?.kind === 'change' &&
          argument.value.phase === 'requested' &&
          argument.value.operation === 'write' &&
          props.writeResult?.complete()
        ) {
          const write = toolResult('write', props.writeResult.json());
          if (
            write?.kind === 'change' &&
            write.value.phase === 'recorded' &&
            write.value.operation === 'write' &&
            write.value.previous !== null
          )
            return { kind: 'change', value: { ...argument.value, previous: write.value.previous } };
        }
        return argument;
    }
  });
  const emptySections = computed(() => {
    const view = projection();
    return (
      !props.original() && !renderer() && view?.kind === 'sections' && view.sections.length === 0
    );
  });
  const quietChangeReceipt = computed(() => {
    const view = projection();
    return (
      !props.original() && !renderer() && view?.kind === 'change' && view.value.phase === 'recorded'
    );
  });
  const readPath = () => {
    if (!props.readArgs?.complete() || props.readArgs.error()) return undefined;
    const args = record(props.readArgs.json());
    return typeof args?.path === 'string' && args.path !== '' ? args.path : undefined;
  };
  effect(() => {
    if (props.showsCommand && (source.complete() || source.error()))
      props.showsCommand(!renderer() && !source.error() && projection()?.kind === 'process');
  });
  effect(() => {
    if (!props.hasContent) return;
    if (props.original()) {
      props.hasContent(true);
      return;
    }
    if (renderer()) {
      props.hasContent(false);
      return;
    }
    if (source.error() || !(family || presentation)) {
      props.hasContent(true);
      return;
    }
    if (source.complete()) props.hasContent(!emptySections());
  });
  const fieldReady = () =>
    props.original() ||
    (source.complete() &&
      (!props.writeResult || props.writeResult.complete() || !!props.writeResult.error())) ||
    !!source.error() ||
    !(family || presentation || renderer());
  const showFieldLoading = delayed(() => !fieldReady(), LOADING_DELAY_MS);
  return (
    <If when={!emptySections()}>
      <If when={props.separated?.() && !quietChangeReceipt()}>
        <ToolFieldDivider />
      </If>
      <If
        when={fieldReady()}
        else={
          <If when={showFieldLoading()}>
            <LoadingIndicator
              label={tr('Reading details…')}
              color={useResolvedTheme().colors.muted}
            />
          </If>
        }
      >
        <If when={terminalRef()}>
          <Button
            emphasis="subtle"
            surface="sheet"
            ref={(node) => {
              terminalLink = node;
            }}
            onPress={() => {
              const ref = terminalRef();
              if (!ref) return;
              props.previewTerminal?.(ref, () => {
                if (!terminalLink) return false;
                terminalLink.focus();
                return true;
              });
            }}
            style={{
              ...resolveControlStyle(useResolvedTheme()),
              alignSelf: 'flex-start',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
            focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
          >
            <Icon
              name="terminal"
              size={14}
              color={resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').secondary}
            />
            <Text
              style={{
                ...resolveSecondaryTextStyle(useResolvedTheme()),
                color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').text,
              }}
            >
              {tr('View output')}
            </Text>
          </Button>
        </If>
        <If
          when={!props.original() && !!renderer() && source.complete() && !source.error()}
          else={
            <If
              when={!props.original() && projection() !== null}
              else={
                <OriginalToolSource
                  source={source}
                  tone={props.reference.field === 'result' ? 'output' : undefined}
                  label={
                    props.reference.field === 'arguments'
                      ? tr('Original arguments')
                      : !props.original() && props.tool().call?.origin === 'executor'
                        ? tr('Output')
                        : tr('Original result')
                  }
                />
              }
            >
              <View selectable>
                <ToolReader
                  value={projection()!}
                  field={props.reference.field}
                  readPath={readPath}
                  source={source}
                  userScroll={props.userScroll}
                />
              </View>
            </If>
          }
        >
          <Each of={renderer() ? [renderer()!] : []} key={(item) => item.key}>
            {(item) => (
              <PluginView
                runtime={plugins}
                contribution={item()}
                sessionId={() => props.sessionId}
                tool={() => ({
                  field: props.reference.field,
                  value: value(),
                  sessionId: props.sessionId,
                  through: props.through,
                  tool: props.tool(),
                  userScroll: props.userScroll,
                })}
              />
            )}
          </Each>
        </If>
      </If>
    </If>
  );
}

function WriteFields(
  props: Omit<Parameters<typeof Field>[0], 'reference' | 'source' | 'writeResult'> & {
    argumentsRef: ToolSourceRef;
    resultRef: ToolSourceRef;
  },
) {
  const result = createToolSource(useHost(), props.resultRef, props.sessionId, props.through);
  return (
    <>
      <Field {...props} reference={props.argumentsRef} writeResult={result} />
      <Field {...props} reference={props.resultRef} source={result} separated={() => true} />
    </>
  );
}

function ReadFields(
  props: Omit<Parameters<typeof Field>[0], 'reference' | 'source' | 'readArgs'> & {
    argumentsRef: ToolSourceRef;
    resultRef: ToolSourceRef;
  },
) {
  const host = useHost();
  const args = createToolSource(host, props.argumentsRef, props.sessionId, props.through);
  const result = createToolSource(host, props.resultRef, props.sessionId, props.through);
  const merged = () =>
    !props.original() &&
    !args.error() &&
    !result.error() &&
    (!result.complete() || toolResult('read', result.json())?.kind === 'read');
  return (
    <>
      <If when={!merged()}>
        <Field {...props} reference={props.argumentsRef} source={args} />
      </If>
      <Field
        {...props}
        reference={props.resultRef}
        source={result}
        readArgs={merged() ? args : undefined}
        separated={() => !merged()}
      />
    </>
  );
}

const useToolShimmer = () => platform.idiom !== 'terminal' && !reduceMotion();

/** A tool whose call is still streaming in has no record to open yet. */
export function LiveToolRow(props: { activity(): ToolActivity }) {
  const phase = () =>
    props.activity().phase === 'preparing' ? tr('Preparing tool') : tr('Running tool');
  const title = () => {
    const value = props.activity();
    return value.source === 'native' && !value.title && !resolveToolPresentation(value)
      ? phase()
      : activityTitle(value);
  };
  return (
    <Disclosure
      label={toolActivitySummary(props.activity(), phase(), title())}
      icon="activity"
      open={false}
      foldable={false}
      terminalInset={resolveControlStyle(useResolvedTheme()).paddingHorizontal}
      onPress={() => {}}
      trailing={
        <If when={!useToolShimmer()}>
          <Status label={phase()} kind={props.activity().phase} />
        </If>
      }
    >
      <If
        when={useToolShimmer()}
        else={
          <Text
            style={{
              ...resolveDisclosureTitleStyle(useResolvedTheme()),
              color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary,
            }}
          >
            {title()}
          </Text>
        }
      >
        <ShimmerText text={title()} style={resolveDisclosureTitleStyle(useResolvedTheme())} />
      </If>
    </Disclosure>
  );
}

export function ToolCard(props: {
  row(): Row;
  progress?(): ToolActivity['phase'] | null;
  sessionId: string;
  ownerKey(): string;
  through(): number;
  expanded(): boolean;
  original(): boolean;
  maxHeight(): number;
  reading?(): void;
  expand(action: { sessionId: string; key: string; value: boolean }): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  showOriginal(action: { sessionId: string; key: string; value: boolean }): void;
  inspect?(key: string): void;
  previewImage(image: ImagePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  userScroll(): void;
  senders?: MessageSenders;
}) {
  const tool = (): HistoryTool | null => props.row().tool ?? null;
  const resolvedPresentation = () => resolveToolPresentation(tool()?.call);
  const family = () => cardFamily(resolvedPresentation());
  const externalTarget = () => tool()?.call?.externalTarget;
  const plugins = viewRuntimeContext();
  const icon = () => {
    switch (externalTarget()?.kind) {
      case 'command':
        return 'terminal';
      case 'file':
        return 'file';
      case 'search':
        return 'search';
      default:
        return activityIcon(resolvedPresentation(), plugins);
    }
  };
  const title = () => {
    const call = tool()?.call;
    if (call?.presentation === providerSearchKey && props.expanded()) return tr('Search the web');
    return progress() === 'preparing' && !resolvedPresentation() && !call?.title
      ? tr('Preparing tool')
      : activityTitle(call, plugins);
  };
  const hasProcessOutcome = (settlement?: string | null) =>
    settlement === 'returned' || settlement === 'failed';
  // Process results already include the recorded command; until read, a
  // returned or failed settlement is taken to show it so arguments are not duplicated.
  const resultShowsCommand = signal<boolean | null>(null);
  const argumentsShown = signal(false);
  const snapshotSummary = signal('');
  const toolRowIdentity = computed(
    () => `${props.sessionId}\0${props.ownerKey()}\0${tool()?.toolUseId ?? ''}`,
  );
  let lastToolRowIdentity = untracked(toolRowIdentity);
  effect(() => {
    const nextIdentity = toolRowIdentity();
    if (nextIdentity === lastToolRowIdentity) return;
    lastToolRowIdentity = nextIdentity;
    untracked(() => {
      resultShowsCommand.set(null);
      argumentsShown.set(false);
      snapshotSummary.set('');
    });
  });
  const presentation = () => activityPresentation(resolvedPresentation());
  const progress = () => {
    const phase = props.progress?.();
    return phase === 'preparing' && tool()?.call?.dispatched ? 'running' : phase;
  };
  const progressLabel = () =>
    progress() === 'preparing' ? tr('Preparing tool') : tr('Running tool');
  const memoryFields = computed(() => {
    const value = tool();
    if (platform.idiom === 'terminal' || value?.call?.presentation !== manageMemoryKey) return [];
    const args = reference(value, 'arguments');
    const output = reference(value, 'result');
    if (!args && !output) return [];
    return [{ args, output, key: JSON.stringify([args?.key ?? null, output?.key ?? null]) }];
  });
  const runtimeSnapshotFields = computed(() => {
    const value = tool();
    if (
      platform.idiom === 'terminal' ||
      resolveToolPresentation(value?.call) !== runtimeSnapshotKey
    ) {
      return [];
    }
    const args = reference(value!, 'arguments');
    const output = reference(value!, 'result');
    if (!args && !output) return [];
    return [{ args, output, key: JSON.stringify([args?.key ?? null, output?.key ?? null]) }];
  });
  const isRuntimeSnapshotFailure = (result: HistoryTool['result'] | null | undefined) =>
    Boolean(
      result &&
        (result.isError ||
          result.settlement === 'failed' ||
          result.settlement === 'rejected' ||
          result.settlement === 'unknown'),
    );
  const runtimeSnapshotSummaryRefs = computed(() => {
    const value = tool();
    if (
      resolveToolPresentation(value?.call) !== runtimeSnapshotKey ||
      !value?.result ||
      isRuntimeSnapshotFailure(value.result)
    ) {
      return [];
    }
    const ref = reference(value, 'result');
    return ref ? [ref] : [];
  });
  const headerTooltip = () => (snapshotSummary() ? `${title()} · ${snapshotSummary()}` : title());
  const references = () =>
    tool() &&
    !searchFields().length &&
    !videoViewFields().length &&
    !memoryFields().length &&
    !runtimeSnapshotFields().length &&
    !writeFields().length &&
    !readFields().length
      ? (['arguments', 'result'] as const).flatMap((field) => {
          const value = reference(tool()!, field);
          const result = tool()!.result;
          const descriptor = presentation();
          if (
            !props.original() &&
            descriptor &&
            !plugins?.renderer(value?.presentation) &&
            field === 'result' &&
            result?.image &&
            !result.isError
          )
            return [];
          if (
            !props.original() &&
            descriptor &&
            !descriptor[field] &&
            !plugins?.renderer(value?.presentation) &&
            (field === 'arguments' || !result?.isError)
          )
            return [];
          if (
            field === 'arguments' &&
            !props.original() &&
            processFamily(family()) &&
            (resultShowsCommand() ?? hasProcessOutcome(result?.settlement))
          )
            return [];
          return value ? [value] : [];
        })
      : [];
  const result = () => (tool() ? reference(tool()!, 'result') : null);
  const searchFields = computed(() => {
    const value = tool();
    if (value?.call?.presentation !== providerSearchKey) return [];
    const args = reference(value, 'arguments')!;
    const output = reference(value, 'result');
    return [{ args, output, key: JSON.stringify([args.key, output?.key]) }];
  });
  const videoViewFields = computed(() => {
    const value = tool();
    if (platform.idiom === 'terminal' || value?.call?.presentation !== videoViewKey) return [];
    const args = reference(value, 'arguments');
    if (!args) return [];
    const output = reference(value, 'result');
    return [{ args, output, key: JSON.stringify([args.key, output?.key]) }];
  });
  const pairedFields = (kind: 'write' | 'read') => {
    const call = tool();
    if (
      family() !== kind ||
      !call?.result ||
      call.result.isError ||
      (kind === 'read' && call.result.image) ||
      plugins?.renderer(call.call?.presentation)
    )
      return [];
    const argumentsRef = reference(call, 'arguments');
    const resultRef = reference(call, 'result');
    return argumentsRef && resultRef ? [{ argumentsRef, resultRef }] : [];
  };
  const writeFields = computed(() => pairedFields('write'));
  const readFields = computed(() => pairedFields('read'));
  const readDetails = () => {
    props.userScroll();
    props.reading?.();
  };
  const images = () => toolImages(tool());
  const imageThrough = () => props.row().metadataThrough ?? props.through();
  const fallbackState = (): { label: string; kind: StatusKind } => {
    const value = tool();
    if (value?.result) {
      if (value.result.settlement === 'unknown') return { label: tr('Unknown'), kind: 'unknown' };
      if (value.result.settlement === 'rejected')
        return { label: tr('Rejected'), kind: 'rejected' };
      if (value.result.isError || value.result.settlement === 'failed')
        return { label: tr('Error'), kind: 'error' };
      if (value.call?.origin === 'executor') return { label: tr('Completed'), kind: 'success' };
      return { label: tr('Recorded'), kind: 'recorded' };
    }
    // History references describe their fence, never current execution liveness.
    return value?.call
      ? value.call.dispatched
        ? { label: tr('Dispatched'), kind: 'dispatched' }
        : { label: tr('Input recorded'), kind: 'pending' }
      : { label: tr('Not completed'), kind: 'pending' };
  };
  const resultDetails = () => {
    const details = tool()?.result?.details;
    const exit = resultShowsCommand() ? null : details?.exitCode;
    const time = details?.durationMs;
    return [
      exit == null ? '' : tr('Exit {code}', { code: String(exit) }),
      time == null ? '' : formatDuration(time, 'tenths'),
    ]
      .filter(Boolean)
      .join(' · ');
  };
  return (
    <View style={{ width: '100%', minWidth: 0, gap: detailsGap }}>
      <Disclosure
        label={
          platform.idiom !== 'terminal' && progress() != null
            ? `${tr('Toggle tool {name}', { name: title() })} · ${progressLabel()}`
            : tr('Toggle tool {name}', { name: headerTooltip() })
        }
        tooltip={headerTooltip()}
        icon={icon()}
        open={props.expanded()}
        terminalInset={resolveControlStyle(useResolvedTheme()).paddingHorizontal}
        onPress={inputAction(props.expand, {
          sessionId: props.sessionId,
          key: props.ownerKey(),
          value: !props.expanded(),
        })}
        trailing={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <If
              when={
                platform.idiom !== 'terminal' &&
                images().length > 0 &&
                (!props.expanded() || !videoViewFields().length || props.original())
              }
            >
              <ToolImageStrip sessionId={props.sessionId} through={imageThrough} images={images} />
            </If>
            <If when={props.expanded() && props.inspect !== undefined}>
              <IconButton
                label={tr('Inspect in execution process')}
                icon="children"
                onPress={inputAction((key: string) => props.inspect?.(key), props.ownerKey())}
              />
            </If>
            <If when={props.expanded()}>
              <IconButton
                label={tr('Toggle original tool details')}
                tooltip={
                  props.original()
                    ? tr('Show readable tool details')
                    : tr('Show original tool data')
                }
                icon="code"
                selected={props.original()}
                onPress={inputAction(props.showOriginal, {
                  sessionId: props.sessionId,
                  key: props.ownerKey(),
                  value: !props.original(),
                })}
              />
            </If>
            <If
              when={progress() != null}
              else={
                <If
                  when={
                    processFamily(family()) &&
                    result() &&
                    hasProcessOutcome(tool()?.result?.settlement)
                  }
                  else={<Status label={fallbackState().label} kind={fallbackState().kind} />}
                >
                  <Each of={result() ? [result()!] : []} key={(value) => value.key}>
                    {(value) => (
                      <Outcome
                        reference={value()}
                        sessionId={props.sessionId}
                        through={props.row().metadataThrough ?? props.through()}
                        fallback={fallbackState}
                      />
                    )}
                  </Each>
                </If>
              }
            >
              <If when={!useToolShimmer()}>
                <Status label={progressLabel()} kind={progress() ?? 'running'} />
              </If>
            </If>
          </View>
        }
      >
        <View
          style={{ flexDirection: 'row', alignItems: 'center', gap: 6, minWidth: 0, flexShrink: 1 }}
        >
          <If
            when={progress() != null && useToolShimmer()}
            else={
              <>
                <Text
                  style={[
                    {
                      ...resolveSecondaryTextStyle(useResolvedTheme()),
                      minWidth: 0,
                      flexShrink: snapshotSummary() ? 0 : 1,
                      color: props.expanded()
                        ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').text
                        : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel')
                            .secondary,
                    },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {title()}
                </Text>
                <Each of={runtimeSnapshotSummaryRefs()} key={(value) => value.key}>
                  {(value) => (
                    <RuntimeSnapshotHeaderSummary
                      reference={value()}
                      sessionId={props.sessionId}
                      through={props.row().metadataThrough ?? props.through()}
                      onSummary={(text) => snapshotSummary.set(text)}
                    />
                  )}
                </Each>
              </>
            }
          >
            <ShimmerText text={title()} style={resolveSecondaryTextStyle(useResolvedTheme())} />
          </If>
          <If when={!useResolvedTheme().terminal}>
            <DisclosureChevron
              open={props.expanded()}
              size={12}
              color={resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted}
            />
          </If>
        </View>
      </Disclosure>
      <If when={props.expanded()}>
        <View style={platform.idiom === 'terminal' ? { paddingLeft: 16 } : cardStyle()}>
          <Scroll
            accessibilityLabel={tr('Tool details')}
            onScrollIntent={readDetails}
            style={{
              minHeight: 16,
              minWidth: 0,
              maxHeight: Math.max(
                16,
                props.maxHeight() -
                  resolveControlStyle(useResolvedTheme()).minHeight -
                  detailsGap -
                  (useResolvedTheme().terminal ? 0 : cardPadding().top + cardPadding().bottom),
              ),
            }}
            contentStyle={{ gap: 12 }}
          >
            <If when={resultDetails() !== ''}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(useResolvedTheme()),
                  color: useResolvedTheme().colors.secondary,
                }}
              >
                {resultDetails()}
              </Text>
            </If>
            <Each of={searchFields()} key={(fields) => fields.key}>
              {(fields) => (
                <ProviderSearchCard
                  args={fields().args}
                  output={fields().output}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  openLink={props.openLink}
                  isError={!!tool()?.result?.isError}
                />
              )}
            </Each>
            <Each of={videoViewFields()} key={(fields) => fields.key}>
              {(fields) => (
                <VideoViewCard
                  args={fields().args}
                  output={fields().output}
                  images={images}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  isError={!!tool()?.result?.isError}
                />
              )}
            </Each>
            <Each of={memoryFields()} key={(fields) => fields.key}>
              {(fields) => (
                <MemoryToolCard
                  args={fields().args}
                  output={fields().output}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  isError={!!tool()?.result?.isError}
                />
              )}
            </Each>
            <Each of={runtimeSnapshotFields()} key={(fields) => fields.key}>
              {(fields) => (
                <RuntimeSnapshotToolCard
                  args={fields().args}
                  output={fields().output}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  isError={isRuntimeSnapshotFailure(tool()?.result)}
                  pendingLabel={() =>
                    progress() != null ? progressLabel() : fallbackState().label
                  }
                />
              )}
            </Each>
            <Each of={writeFields()} key={(fields) => fields.resultRef.key}>
              {(fields) => (
                <WriteFields
                  argumentsRef={fields().argumentsRef}
                  resultRef={fields().resultRef}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  userScroll={readDetails}
                  tool={() => tool()!}
                />
              )}
            </Each>
            <Each of={readFields()} key={(fields) => fields.resultRef.key}>
              {(fields) => (
                <ReadFields
                  argumentsRef={fields().argumentsRef}
                  resultRef={fields().resultRef}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  userScroll={readDetails}
                  tool={() => tool()!}
                />
              )}
            </Each>
            <Each of={references()} key={(value) => value.key}>
              {(value) => (
                <Field
                  reference={value()}
                  sessionId={props.sessionId}
                  through={props.row().metadataThrough ?? props.through()}
                  original={props.original}
                  userScroll={readDetails}
                  tool={() => tool()!}
                  senders={props.senders}
                  previewTerminal={props.previewTerminal}
                  hasContent={
                    value().field === 'arguments' ? (shown) => argumentsShown.set(shown) : undefined
                  }
                  separated={
                    value().field === 'result'
                      ? () =>
                          argumentsShown() &&
                          references().some((item) => item.field === 'arguments')
                      : undefined
                  }
                  showsCommand={
                    value().field === 'result'
                      ? (shown) => resultShowsCommand.set(shown)
                      : undefined
                  }
                />
              )}
            </Each>
            <If
              when={
                images().length > 0 &&
                argumentsShown() &&
                references().some((item) => item.field === 'arguments') &&
                !references().some((item) => item.field === 'result')
              }
            >
              <ToolFieldDivider />
            </If>
            <If when={!videoViewFields().length || props.original()}>
              <Each of={images()} key={(value) => value.key}>
                {(value) => (
                  <ToolImage
                    sessionId={props.sessionId}
                    through={imageThrough}
                    position={value().position}
                    image={value().image}
                    preview={props.previewImage}
                  />
                )}
              </Each>
            </If>
            <If
              when={
                !searchFields().length &&
                !writeFields().length &&
                !readFields().length &&
                !videoViewFields().length &&
                !memoryFields().length &&
                !runtimeSnapshotFields().length &&
                !references().length &&
                images().length === 0
              }
            >
              <Text
                style={[
                  {
                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                    color: useResolvedTheme().colors.muted,
                  },
                  { userSelect: 'text' },
                ]}
              >
                {presentation()
                  ? result()
                    ? tr('No additional details')
                    : tr('Waiting for tool result')
                  : props.row().text ||
                    tr('Original tool source is unavailable in this history row.')}
              </Text>
            </If>
          </Scroll>
        </View>
      </If>
    </View>
  );
}
