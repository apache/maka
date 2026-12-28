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
  createAnimatedValue,
  Easing,
  effect,
  type JSX,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { ContextMenu, MenuItem, Tooltip } from 'nsh/base';
import type { ComposerDropBounds } from '../../../../packages/plugin-sdk/src/composer-view.js';
import {
  deriveBakaChoiceViewportStrip,
  type BakaChoiceViewportStripState,
} from './bakaChoicesCore';
import type { ActiveWorker } from './bakaTranscriptCore';
import {
  buildWorkerGridRows,
  DEFAULT_VISIBLE_WORKER_PILLS,
  parseWorkerPillTitle,
  shownWorkers,
  workerGridColumns,
  workerLabel,
  workerPillStatus,
  workerStatus,
} from './bakaWorkerStatus';
import { BakaChoiceViewportStrip, type BakaChoiceViewportStripProps } from './ComposerDetails';
import { createDropSession, DragGhostOverlay, dragSupported } from './dragDrop';
import { Icon } from './Icon';
import { AgentLoader } from './Loading';
import { tr } from './locale';
import {
  pinnedPromptPillState,
  promptTemplatePillLabel,
  promptTemplatePreview,
  type PromptTemplate,
} from './promptTemplatesCore';
import {
  Button,
  C,
  captionTextStyle,
  controlDisabledStyle,
  filledActiveStyle,
  dropdownMotionProps,
  filledHoverStyle,
  floatingStyle,
  motion,
  tooltipMotionProps,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  menuRowHoverStyle,
  menuRowStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  richTooltipStyle,
  textTooltip,
  tooltipTextStyle,
} from './ui';

const COMPOSER_DROP_TARGET_ID = 'composer';
const DROP_HIT_SLOP = 8;

function workerMarker(activity: ActiveWorker['activity']) {
  switch (activity) {
    case 'completed':
      return { name: 'check', color: C.success } as const;
    case 'cancelled':
      return { name: 'stop', color: C.muted } as const;
    case 'blocked':
      return { name: 'lock', color: C.danger } as const;
    case 'failed':
      return { name: 'close', color: C.danger } as const;
    case 'retrying':
    case 'awaitingAccess':
    case 'waiting':
      return { name: 'pause', color: C.warning } as const;
    default:
      return { name: 'activity', color: C.accentText } as const;
  }
}

function workerStatusColor(activity: ActiveWorker['activity']): string {
  switch (activity) {
    case 'completed':
      return C.success;
    case 'blocked':
    case 'failed':
      return C.danger;
    case 'retrying':
    case 'awaitingAccess':
    case 'waiting':
      return C.warning;
    default:
      return C.secondary;
  }
}

function isWaitingActivity(activity: ActiveWorker['activity']): boolean {
  return activity === 'waiting' || activity === 'retrying' || activity === 'awaitingAccess';
}

function WorkerPillEnter(props: { animate: boolean; children: JSX.Element }) {
  if (!props.animate || platform.idiom === 'terminal' || reduceMotion()) {
    return <View style={{ flex: 1, minWidth: 0 }}>{props.children}</View>;
  }
  const progress = createAnimatedValue(0);
  void progress.timing(1, {
    duration: motion.indicatorIn,
    easing: Easing.bezier(...motion.easeCurve),
  });
  cleanup(() => progress.stop());
  return (
    <View
      style={{
        flex: 1,
        minWidth: 0,
        opacity: progress,
        transform: [
          { scale: progress.interpolate({ inputRange: [0, 1], outputRange: [0.96, 1] }) },
        ],
      }}
    >
      {props.children}
    </View>
  );
}

export function BakaWorkerPills(props: {
  workers: () => readonly ActiveWorker[];
  pinnedTemplates?: () => readonly PromptTemplate[];
  onActivatePinnedTemplate?(
    template: PromptTemplate,
    modifiers: { alt: boolean; shift: boolean },
  ): void;
  canSendPinnedTemplate?(): boolean;
  canInsertPinnedTemplate?(): boolean;
  pinnedSendBlockMessage?(): string | null;
  open?(id: string): void;
  reference?(worker: ActiveWorker): void;
  canReference?(): boolean;
  measureDropTarget?(): Promise<ComposerDropBounds | null>;
  onDragOverTarget?(label: string | null): void;
  choiceStrip?: BakaChoiceViewportStripProps;
}) {
  const expanded = signal(false);
  const containerWidth = signal(0);
  const seenWorkerIds = new Set<string>(
    untracked(() => props.workers()).map((worker) => worker.id),
  );
  const consumeWorkerEnter = (id: string): boolean => {
    if (seenWorkerIds.has(id)) return false;
    seenWorkerIds.add(id);
    return true;
  };
  let suppressedPressId: string | null = null;
  let suppressedPressTimer: ReturnType<typeof setTimeout> | null = null;

  const canReference = () => Boolean(props.reference) && (props.canReference?.() ?? true);
  const canDrag = () => dragSupported() && canReference() && Boolean(props.measureDropTarget);

  const visibleWorkers = computed(() =>
    shownWorkers(props.workers(), expanded(), DEFAULT_VISIBLE_WORKER_PILLS),
  );
  const gridColumns = computed(() => workerGridColumns(containerWidth(), platform.idiom));
  const workerRows = computed(() =>
    buildWorkerGridRows(
      visibleWorkers(),
      gridColumns(),
      props.workers().length > DEFAULT_VISIBLE_WORKER_PILLS,
    ),
  );

  const dropSession = createDropSession<ActiveWorker, 'composer'>({
    slop: DROP_HIT_SLOP,
    measureTargets: () =>
      (props.measureDropTarget?.() ?? Promise.resolve(null)).then((bounds) =>
        bounds
          ? [
              {
                id: COMPOSER_DROP_TARGET_ID,
                data: 'composer' as const,
                rect: {
                  left: bounds.x,
                  top: bounds.y,
                  width: bounds.width,
                  height: bounds.height,
                },
              },
            ]
          : [],
      ),
    onDrop: (worker) => props.reference?.(worker),
  });

  const dragActive = computed(() => dropSession.isDragging());
  const draggedWorkerId = computed(() => dropSession.state()?.item.id ?? null);
  const dragTargetLabel = computed(() => {
    const current = dropSession.state();
    return current?.target ? current.label : null;
  });

  effect(() => {
    props.onDragOverTarget?.(dragTargetLabel());
  });

  const clearSuppressedPressTimer = () => {
    if (suppressedPressTimer !== null) {
      clearTimeout(suppressedPressTimer);
      suppressedPressTimer = null;
    }
  };

  const suppressPress = (id: string) => {
    clearSuppressedPressTimer();
    suppressedPressId = id;
  };

  const clearSuppressedPress = (id: string) => {
    clearSuppressedPressTimer();
    suppressedPressTimer = setTimeout(() => {
      suppressedPressTimer = null;
      if (suppressedPressId === id) suppressedPressId = null;
    }, 0);
  };

  cleanup(() => {
    clearSuppressedPressTimer();
    suppressedPressId = null;
    dropSession.cancel();
    props.onDragOverTarget?.(null);
  });

  effect(() => {
    const workers = props.workers();
    const activeIds = new Set(workers.map((worker) => worker.id));
    for (const id of seenWorkerIds) {
      if (!activeIds.has(id)) seenWorkerIds.delete(id);
    }
    if (workers.length <= DEFAULT_VISIBLE_WORKER_PILLS && untracked(expanded)) {
      expanded.set(false);
    }
  });

  effect(() => {
    if (!canDrag() && untracked(draggedWorkerId) !== null) {
      dropSession.cancel();
    }
  });

  effect(() => {
    windowSize();
    if (untracked(dragActive)) dropSession.invalidate();
  });

  const pinned = () => props.pinnedTemplates?.() ?? [];
  const choiceStripConfig = props.choiceStrip;
  const choiceStripState = computed<BakaChoiceViewportStripState>(() => {
    if (!choiceStripConfig) {
      return deriveBakaChoiceViewportStrip([], {
        inChatView: true,
        loadedEntryKeys: new Set(),
        visibleRowKeys: new Set(),
      });
    }
    const snapshot = choiceStripConfig.visibility();
    if (!snapshot) {
      return deriveBakaChoiceViewportStrip([], {
        inChatView: true,
        loadedEntryKeys: new Set(),
        visibleRowKeys: new Set(),
      });
    }
    return deriveBakaChoiceViewportStrip(
      choiceStripConfig.openChoices(),
      snapshot,
      choiceStripConfig.lastFocusedKey?.() ?? null,
    );
  });
  const hasChoicePill = () => choiceStripState().visible;
  const hasControlRow = () => pinned().length > 0 || hasChoicePill();
  const hasPills = () => hasControlRow() || props.workers().length > 0;
  const canSendPinned = () => props.canSendPinnedTemplate?.() ?? true;
  const canInsertPinned = () => props.canInsertPinnedTemplate?.() ?? true;
  const pinnedSendBlockMessage = () => props.pinnedSendBlockMessage?.() ?? null;
  const pillHeight = () => (platform.idiom === 'terminal' ? undefined : isTouchIdiom() ? 36 : 28);
  const workerPillRadius = () =>
    radius(platform.idiom === 'terminal' ? 6 : isTouchIdiom() ? PILL : 12);
  const barLabel = () => {
    const hasPinned = pinned().length > 0;
    const hasWorkers = props.workers().length > 0;
    const hasChoice = hasChoicePill();
    if (!hasChoice) {
      if (hasPinned && hasWorkers) return tr('Baka shortcuts and active tasks');
      if (hasPinned) return tr('Pinned prompt shortcuts');
      return tr('Active Baka tasks');
    }
    if (!hasPinned && !hasWorkers) return tr('Jump to pending choice');
    const parts: string[] = [];
    if (hasPinned) parts.push(tr('Pinned prompt shortcuts'));
    parts.push(tr('bakaChoice.pendingCount', { count: choiceStripState().openCount }));
    if (hasWorkers) parts.push(tr('Active Baka tasks'));
    return parts.join(' · ');
  };

  const hiddenCount = () => Math.max(0, props.workers().length - DEFAULT_VISIBLE_WORKER_PILLS);
  const toggleLabel = () =>
    expanded() ? tr('Collapse tasks') : tr('Show {count} more tasks', { count: hiddenCount() });

  return (
    <If when={hasPills()}>
      <View
        accessibilityLabel={barLabel()}
        onLayout={({ bounds }) => {
          const next = Math.floor(bounds.size.width);
          if (next > 0 && next !== untracked(containerWidth)) {
            containerWidth.set(next);
          }
        }}
        style={{
          flexDirection: 'column',
          alignItems: 'stretch',
          gap: 6,
          paddingHorizontal: 0,
          marginBottom: 8,
          flexShrink: 0,
        }}
      >
        <If when={hasControlRow()}>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              gap: 6,
              flexShrink: 0,
            }}
          >
            <Each of={pinned()} key={(template) => template.id}>
              {(template) => {
                const initialPressKey = `prompt:${template().id}`;
                cleanup(() => {
                  if (suppressedPressId === initialPressKey) {
                    clearSuppressedPressTimer();
                    suppressedPressId = null;
                  }
                });
                const label = () => promptTemplatePillLabel(template());
                const pillState = () =>
                  pinnedPromptPillState({
                    template: template(),
                    canSend: canSendPinned(),
                    canInsert: canInsertPinned(),
                    sendBlockMessage: pinnedSendBlockMessage(),
                  });
                const defaultAction = () => pillState().defaultAction;
                const disabled = () => pillState().disabled;
                const sendBlocked = () => pillState().sendBlocked;
                const heading = () => {
                  const title = template().title.trim();
                  const slash = `/${template().name}`;
                  if (!title || title.toLowerCase() === template().name.toLowerCase()) return slash;
                  return `${slash} · ${title}`;
                };
                const preview = () => promptTemplatePreview(template().content, 120);
                const blockMessage = () => pillState().blockMessage;
                const actionHint = () => {
                  switch (pillState().actionHint) {
                    case 'send_or_insert':
                      return tr('Click to send · Alt/Shift-click to insert');
                    case 'insert_or_send':
                      return tr('Click to insert · Alt/Shift-click to send');
                    case 'insert_only':
                      return tr('Click to insert');
                    case 'alt_insert':
                      return tr('Alt/Shift-click to insert');
                    default:
                      return null;
                  }
                };
                const accessibleLabel = () =>
                  defaultAction() === 'send'
                    ? tr('Send prompt {label}', { label: label() })
                    : tr('Insert prompt {label}', { label: label() });

                return (
                  <View
                    role="button"
                    focusable={!disabled()}
                    disabled={disabled()}
                    accessibilityLabel={accessibleLabel()}
                    tooltip={
                      <Tooltip
                        disabled={dragActive()}
                        placement="top"
                        {...tooltipMotionProps('top')}
                        style={richTooltipStyle()}
                      >
                        <View style={{ gap: 2 }}>
                          <Text
                            style={[
                              tooltipTextStyle(),
                              { fontWeight: fontWeights.medium, numberOfLines: 1 },
                            ]}
                          >
                            {heading()}
                          </Text>
                          <If when={preview().length > 0}>
                            <Text
                              style={[tooltipTextStyle(), { color: C.secondary, numberOfLines: 2 }]}
                            >
                              {preview()}
                            </Text>
                          </If>
                          <If when={blockMessage() !== null}>
                            <Text
                              style={[
                                tooltipTextStyle(),
                                {
                                  color: C.warning,
                                  numberOfLines: 2,
                                },
                              ]}
                            >
                              {blockMessage()!}
                            </Text>
                          </If>
                          <If when={actionHint() !== null}>
                            <Text
                              style={[
                                tooltipTextStyle(),
                                {
                                  color: C.muted,
                                  numberOfLines: 2,
                                },
                              ]}
                            >
                              {actionHint()!}
                            </Text>
                          </If>
                        </View>
                      </Tooltip>
                    }
                    onPress={(event) => {
                      if (disabled()) return;
                      const pressKey = `prompt:${template().id}`;
                      if (suppressedPressId === pressKey) {
                        clearSuppressedPressTimer();
                        suppressedPressId = null;
                        return;
                      }
                      props.onActivatePinnedTemplate?.(template(), {
                        alt: Boolean(event?.modifiers?.alt),
                        shift: Boolean(event?.modifiers?.shift),
                      });
                    }}
                    onKeyDown={(event) => {
                      if (disabled()) return;
                      if (event.key === 'Enter' && (event.modifiers.alt || event.modifiers.shift)) {
                        const pressKey = `prompt:${template().id}`;
                        suppressPress(pressKey);
                        clearSuppressedPress(pressKey);
                        props.onActivatePinnedTemplate?.(template(), {
                          alt: Boolean(event.modifiers.alt),
                          shift: Boolean(event.modifiers.shift),
                        });
                      }
                    }}
                    style={{
                      height: pillHeight(),
                      paddingHorizontal: platform.idiom === 'terminal' ? 6 : 10,
                      paddingVertical: platform.idiom === 'terminal' ? 2 : 0,
                      borderRadius: radius(platform.idiom === 'terminal' ? 6 : PILL),
                      backgroundColor: C.cardRaised,
                      borderWidth: lineWidth(),
                      borderColor: platform.idiom === 'terminal' ? C.line : C.lineSoft,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                      maxWidth: 220,
                      flexShrink: 1,
                      minWidth: 0,
                      cursor: disabled() ? 'default' : 'pointer',
                    }}
                    hoverStyle={disabled() ? undefined : filledHoverStyle(C.cardRaised)}
                    activeStyle={disabled() ? undefined : filledActiveStyle(C.cardRaised)}
                    focusStyle={quietFocusStyle()}
                    disabledStyle={controlDisabledStyle}
                  >
                    <View style={{ flexShrink: 0 }}>
                      <Icon
                        name="snippet"
                        size={12}
                        color={disabled() ? C.muted : sendBlocked() ? C.secondary : C.accentText}
                      />
                    </View>
                    <Text
                      style={[
                        {
                          ...captionTextStyle,
                          fontWeight: fontWeights.medium,
                          color: disabled() ? C.muted : sendBlocked() ? C.secondary : C.text,
                          flexShrink: 1,
                          minWidth: 0,
                        },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {label()}
                    </Text>
                    <View style={{ flexShrink: 0 }}>
                      <Icon
                        name={defaultAction() === 'insert' ? 'edit' : 'send'}
                        size={10}
                        color={disabled() || sendBlocked() ? C.muted : C.secondary}
                      />
                    </View>
                  </View>
                );
              }}
            </Each>
            <If when={pinned().length > 0 && hasChoicePill()}>
              <If
                when={platform.idiom === 'terminal'}
                else={
                  <View
                    style={{
                      width: lineWidth(),
                      height: 14,
                      backgroundColor: C.line,
                      marginHorizontal: 2,
                      flexShrink: 0,
                    }}
                  />
                }
              >
                <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>│</Text>
              </If>
            </If>
            {choiceStripConfig ? (
              <BakaChoiceViewportStrip
                strip={choiceStripState}
                openChoices={() => choiceStripConfig.openChoices()}
                visibility={() => choiceStripConfig.visibility()}
                lastFocusedKey={() => choiceStripConfig.lastFocusedKey?.() ?? null}
                onJumpChoice={(choice) => choiceStripConfig.onJumpChoice(choice)}
                onDismissAll={choiceStripConfig.onDismissAll}
              />
            ) : null}
          </View>
        </If>
        <If when={props.workers().length > 0}>
          <View style={{ flexDirection: 'column', alignItems: 'stretch', gap: 6, flexShrink: 0 }}>
            <Each of={workerRows()} key={(row) => row.index}>
              {(row) => (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    flexShrink: 0,
                    ...(pillHeight() !== undefined ? { height: pillHeight() } : {}),
                  }}
                >
                  <Each of={row().slots} key={(slot) => slot.key}>
                    {(slot) => {
                      const initialSlot = untracked(slot);
                      if (initialSlot.kind === 'spacer') {
                        return (
                          <View accessibilityElementsHidden style={{ flex: 1, minWidth: 0 }} />
                        );
                      }
                      if (initialSlot.kind === 'toggle') {
                        return (
                          <View
                            style={{
                              flex: 1,
                              minWidth: 0,
                              flexDirection: 'row',
                              alignItems: 'center',
                            }}
                          >
                            <Button
                              accessibilityLabel={toggleLabel()}
                              tooltip={textTooltip(toggleLabel)}
                              onPress={() => expanded.set(!expanded())}
                              style={{
                                height: pillHeight(),
                                paddingHorizontal: 10,
                                paddingVertical: platform.idiom === 'terminal' ? 2 : 0,
                                borderRadius: workerPillRadius(),
                                backgroundColor: 'transparent',
                                borderWidth: lineWidth(),
                                borderColor: C.lineSoft,
                                justifyContent: 'center',
                                alignItems: 'center',
                                flexShrink: 0,
                              }}
                              hoverStyle={quietHoverStyle()}
                              activeStyle={quietActiveStyle()}
                              focusStyle={quietFocusStyle()}
                            >
                              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                                {expanded() ? tr('Collapse tasks') : '+' + hiddenCount()}
                              </Text>
                            </Button>
                          </View>
                        );
                      }
                      const initialWorker = initialSlot.worker;
                      const worker = () => {
                        const current = slot();
                        return current.kind === 'worker' ? current.worker : initialWorker;
                      };
                      const initialId = initialWorker.id;
                      const shouldAnimate = consumeWorkerEnter(initialId);
                      cleanup(() => {
                        if (untracked(draggedWorkerId) === initialId) dropSession.cancel();
                        if (suppressedPressId === initialId) {
                          clearSuppressedPressTimer();
                          suppressedPressId = null;
                        }
                      });

                      const parsed = () => parseWorkerPillTitle(worker().title);
                      const pillStatus = () => workerPillStatus(worker(), tr);
                      const detailStatus = () => workerStatus(worker(), tr);
                      const shortLabel = () => parsed().shortLabel;
                      const hasTitle = () =>
                        shortLabel().length > 0 && shortLabel() !== pillStatus();
                      const label = () => shortLabel() || pillStatus();
                      const fullTitle = () => {
                        const detail = parsed().detail;
                        return detail && detail !== detailStatus() ? detail : '';
                      };
                      const marker = () => workerMarker(worker().activity);
                      const statusColor = () => workerStatusColor(worker().activity);
                      const isDragging = () => draggedWorkerId() === worker().id;

                      const dragHandlers = dropSession.draggableProps(
                        () => worker(),
                        () => ({
                          label: label(),
                          icon: marker().name,
                          disabled: !canDrag(),
                        }),
                      );

                      const pill = (
                        <View
                          role="button"
                          focusable
                          accessibilityLabel={workerLabel(worker(), tr)}
                          tooltip={
                            <Tooltip
                              disabled={dragActive()}
                              placement="top"
                              {...tooltipMotionProps('top')}
                              style={richTooltipStyle()}
                            >
                              <View style={{ gap: 2 }}>
                                <If when={fullTitle().length > 0}>
                                  <Text
                                    style={[
                                      tooltipTextStyle(),
                                      { fontWeight: fontWeights.medium, numberOfLines: 2 },
                                    ]}
                                  >
                                    {fullTitle()}
                                  </Text>
                                </If>
                                <Text
                                  style={[
                                    tooltipTextStyle(),
                                    { color: C.secondary, numberOfLines: 3 },
                                  ]}
                                >
                                  {detailStatus()}
                                </Text>
                              </View>
                            </Tooltip>
                          }
                          onPress={() => {
                            const id = worker().id;
                            if (suppressedPressId === id) {
                              clearSuppressedPressTimer();
                              suppressedPressId = null;
                              return;
                            }
                            props.open?.(id);
                          }}
                          onKeyDown={(event) => {
                            if (
                              canReference() &&
                              (event.key === '@' ||
                                (event.key === 'Enter' && event.modifiers.shift))
                            ) {
                              const id = worker().id;
                              suppressPress(id);
                              clearSuppressedPress(id);
                              props.reference?.(worker());
                            }
                          }}
                          onMoveShouldSetResponder={dragHandlers.onMoveShouldSetResponder}
                          onResponderTerminationRequest={dragHandlers.onResponderTerminationRequest}
                          onResponderGrant={(event) => {
                            const granted = dragHandlers.onResponderGrant(event);
                            if (granted) suppressPress(worker().id);
                            return granted;
                          }}
                          onResponderMove={dragHandlers.onResponderMove}
                          onResponderRelease={(event) => {
                            const id = worker().id;
                            dropSession.invalidate();
                            dragHandlers.onResponderRelease(event);
                            clearSuppressedPress(id);
                          }}
                          onResponderTerminate={() => {
                            const id = worker().id;
                            dragHandlers.onResponderTerminate();
                            clearSuppressedPress(id);
                          }}
                          style={{
                            height: pillHeight(),
                            paddingHorizontal: platform.idiom === 'terminal' ? 6 : 10,
                            paddingVertical: platform.idiom === 'terminal' ? 2 : 0,
                            borderRadius: workerPillRadius(),
                            backgroundColor: C.card,
                            borderWidth: lineWidth(),
                            borderColor: platform.idiom === 'terminal' ? C.line : C.lineSoft,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            width: '100%',
                            minWidth: 0,
                            opacity: isDragging() ? 0.38 : 1,
                            cursor: isDragging() ? 'grabbing' : canDrag() ? 'grab' : 'pointer',
                          }}
                          hoverStyle={filledHoverStyle(C.card)}
                          activeStyle={filledActiveStyle(C.card)}
                          focusStyle={quietFocusStyle()}
                        >
                          <View style={{ flexShrink: 0 }}>
                            <If
                              when={worker().activity === 'working'}
                              else={
                                <View
                                  style={
                                    isWaitingActivity(worker().activity) &&
                                    platform.idiom !== 'terminal' &&
                                    !reduceMotion()
                                      ? {
                                          animationName: 'pulse',
                                          animationDuration: motion.pulse,
                                          animationTimingFunction: 'ease-in-out',
                                          animationIterationCount: 'infinite',
                                          animationFrameRate: 24,
                                        }
                                      : undefined
                                  }
                                >
                                  <Icon name={marker().name} size={13} color={marker().color} />
                                </View>
                              }
                            >
                              <AgentLoader
                                state={() => 'working'}
                                size={14}
                                color={() => C.accentText}
                                surface={() => C.card}
                                nudgeY={0}
                              />
                            </If>
                          </View>
                          <If when={hasTitle()}>
                            <Text
                              style={[
                                {
                                  ...captionTextStyle,
                                  fontWeight: fontWeights.medium,
                                  color: C.text,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {shortLabel()}
                            </Text>
                          </If>
                          <Text
                            style={[
                              {
                                ...captionTextStyle,
                                fontWeight: hasTitle() ? fontWeights.regular : fontWeights.medium,
                                color: hasTitle() ? statusColor() : C.text,
                                flexShrink: hasTitle() ? 0 : 1,
                                minWidth: 0,
                                maxWidth: hasTitle() ? 96 : undefined,
                              },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {pillStatus()}
                          </Text>
                        </View>
                      );

                      return (
                        <WorkerPillEnter animate={shouldAnimate}>
                          <ContextMenu
                            disabled={dragActive() || (!canReference() && !props.open)}
                            offset={4}
                            margin={8}
                            {...dropdownMotionProps()}
                            popupStyle={floatingStyle()}
                            trigger={pill}
                          >
                            <If when={canReference()}>
                              <MenuItem
                                accessibilityLabel={tr('Reference in composer')}
                                onSelect={() => props.reference?.(worker())}
                                style={menuRowStyle()}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Icon name="reply" color={C.secondary} />
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Reference in composer')}
                                </Text>
                              </MenuItem>
                            </If>
                            <If when={Boolean(props.open)}>
                              <MenuItem
                                accessibilityLabel={tr('Open conversation')}
                                onSelect={() => props.open?.(worker().id)}
                                style={menuRowStyle()}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Icon name="conversation" color={C.secondary} />
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Open conversation')}
                                </Text>
                              </MenuItem>
                            </If>
                          </ContextMenu>
                        </WorkerPillEnter>
                      );
                    }}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </If>
      </View>
      <DragGhostOverlay
        active={() => {
          const current = dropSession.state();
          if (!current) return null;
          return {
            label: current.label,
            point: current.point,
            icon: current.target ? 'reply' : dropSession.icon(),
          };
        }}
      />
    </If>
  );
}
