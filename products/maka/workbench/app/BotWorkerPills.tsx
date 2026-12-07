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
  keymap,
  Overlay,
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
import type { ActiveWorker } from './botTranscriptCore';
import {
  createWorkerPillDragController,
  DEFAULT_VISIBLE_WORKER_PILLS,
  formatWorkerPillStatus,
  parseWorkerPillTitle,
  shownWorkers,
  workerLabel,
  workerStatus,
  type WorkerPillDragState,
} from './botWorkerStatus';
import { Icon } from './Icon';
import { FadingText, LoadingIndicator } from './Loading';
import { tr } from './locale';
import {
  Button,
  C,
  captionTextStyle,
  filledActiveStyle,
  filledHoverStyle,
  floatingStyle,
  fontWeights,
  isTouchIdiom,
  lineWidth,
  menuDetailTextStyle,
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

const DRAG_THRESHOLD_PX = 6;
const GHOST_OFFSET_X = 24;
const GHOST_OFFSET_Y = 14;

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

export function BotWorkerPills(props: {
  workers: () => readonly ActiveWorker[];
  open?(id: string): void;
  reference?(worker: ActiveWorker): void;
  canReference?(): boolean;
  measureDropTarget?(): Promise<ComposerDropBounds | null>;
  onDragChange?(state: WorkerPillDragState | null): void;
}) {
  const expanded = signal(false);
  const dragging = signal<WorkerPillDragState | null>(null);
  let suppressedPressId: string | null = null;
  let suppressedPressTimer: ReturnType<typeof setTimeout> | null = null;

  const canReference = () => Boolean(props.reference) && (props.canReference?.() ?? true);
  const canDrag = () =>
    platform.idiom !== 'terminal' &&
    !isTouchIdiom() &&
    canReference() &&
    Boolean(props.measureDropTarget);

  const visibleWorkers = computed(() =>
    shownWorkers(props.workers(), expanded(), DEFAULT_VISIBLE_WORKER_PILLS),
  );

  const publishDrag = (next: WorkerPillDragState | null) => {
    dragging.set(next);
    props.onDragChange?.(next);
  };

  const dragController = createWorkerPillDragController({
    onState: publishDrag,
    onDrop: (worker) => props.reference?.(worker),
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
    dragController.cancel();
    props.onDragChange?.(null);
  });

  effect(() => {
    if (props.workers().length <= DEFAULT_VISIBLE_WORKER_PILLS && untracked(expanded)) {
      expanded.set(false);
    }
  });

  // NSH responder-owning views do not emit onResponderTerminate when unmounted mid-drag.
  effect(() => {
    const allowed = canDrag();
    const visible = visibleWorkers();
    const current = untracked(dragging);
    if (!current) return;
    if (!allowed || !visible.some((worker) => worker.id === current.worker.id)) {
      dragController.cancel();
    }
  });

  effect(() => {
    if (dragging() !== null) {
      return keymap.bind('escape', () => dragController.cancel(), { when: 'always' });
    }
  });

  effect(() => {
    windowSize();
    if (untracked(dragging) !== null) dragController.refresh();
  });

  const hiddenCount = () => Math.max(0, props.workers().length - DEFAULT_VISIBLE_WORKER_PILLS);
  const toggleLabel = () =>
    expanded() ? tr('Collapse tasks') : tr('Show {count} more tasks', { count: hiddenCount() });

  return (
    <If when={props.workers().length > 0}>
      <View
        accessibilityLabel={tr('Active bot tasks')}
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 6,
          paddingHorizontal: platform.idiom === 'terminal' ? 0 : 4,
          paddingBottom: 8,
          flexShrink: 0,
        }}
      >
        <Each of={visibleWorkers()} key={(worker) => worker.id}>
          {(worker) => {
            const initialId = worker().id;
            cleanup(() => {
              if (dragging()?.worker.id === initialId) dragController.cancel();
              if (suppressedPressId === initialId) {
                clearSuppressedPressTimer();
                suppressedPressId = null;
              }
            });

            const parsed = () => parseWorkerPillTitle(worker().title);
            const status = () => workerStatus(worker(), tr);
            const shortLabel = () => parsed().shortLabel;
            const hasTitle = () => shortLabel().length > 0 && shortLabel() !== status();
            const compactStatus = () => formatWorkerPillStatus(status());
            const label = () => shortLabel() || compactStatus();
            const fullTitle = () => {
              const detail = parsed().detail;
              return detail && detail !== status() ? detail : '';
            };
            const marker = () => workerMarker(worker().activity);
            const statusColor = () => workerStatusColor(worker().activity);
            const isDragging = () => dragging()?.worker.id === worker().id;

            const pill = (
              <View
                role="button"
                focusable
                accessibilityLabel={workerLabel(worker(), tr)}
                tooltip={
                  <Tooltip
                    disabled={dragging() !== null}
                    placement="top"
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
                      <Text style={[tooltipTextStyle(), { color: C.muted, numberOfLines: 1 }]}>
                        {status()}
                      </Text>
                      <If when={canDrag()}>
                        <Text
                          style={[
                            menuDetailTextStyle,
                            { color: C.muted, paddingTop: 2, numberOfLines: 1 },
                          ]}
                        >
                          {tr('Drag to composer to reference')}
                        </Text>
                      </If>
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
                    (event.key === '@' || (event.key === 'Enter' && event.modifiers.shift))
                  ) {
                    const id = worker().id;
                    suppressPress(id);
                    clearSuppressedPress(id);
                    props.reference?.(worker());
                  }
                }}
                onMoveShouldSetResponder={(_event, gesture) =>
                  canDrag() && Math.hypot(gesture.dx, gesture.dy) > DRAG_THRESHOLD_PX
                }
                onResponderTerminationRequest={() => false}
                onResponderGrant={(event) => {
                  const current = worker();
                  suppressPress(current.id);
                  dragController.start(
                    current,
                    label(),
                    { pageX: event.pageX, pageY: event.pageY },
                    () => props.measureDropTarget?.() ?? Promise.resolve(null),
                  );
                  return true;
                }}
                onResponderMove={(event) => {
                  dragController.move({ pageX: event.pageX, pageY: event.pageY });
                }}
                onResponderRelease={(event) => {
                  const id = worker().id;
                  dragController.release({ pageX: event.pageX, pageY: event.pageY });
                  clearSuppressedPress(id);
                }}
                onResponderTerminate={() => {
                  const id = worker().id;
                  dragController.cancel();
                  clearSuppressedPress(id);
                }}
                style={{
                  height: platform.idiom === 'terminal' ? undefined : 26,
                  paddingHorizontal: platform.idiom === 'terminal' ? 6 : 9,
                  paddingVertical: platform.idiom === 'terminal' ? 2 : 0,
                  borderRadius: radius(platform.idiom === 'terminal' ? 6 : PILL),
                  backgroundColor: C.card,
                  borderWidth: lineWidth(),
                  borderColor: platform.idiom === 'terminal' ? C.line : C.lineSoft,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  maxWidth: 290,
                  flexShrink: 1,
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
                                animationDuration: 2000,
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
                    <LoadingIndicator size={13} color={C.accentText} label={status()} />
                  </If>
                </View>
                <If when={hasTitle()}>
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                        flexShrink: 1,
                        minWidth: 0,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {shortLabel()}
                  </Text>
                  <Text style={{ ...captionTextStyle, color: C.muted, flexShrink: 0 }}>·</Text>
                </If>
                <View
                  style={{
                    flexShrink: hasTitle() ? 0 : 1,
                    minWidth: 0,
                    maxWidth: hasTitle() ? 140 : undefined,
                  }}
                >
                  <FadingText
                    text={compactStatus()}
                    style={{
                      ...captionTextStyle,
                      fontWeight: hasTitle() ? fontWeights.regular : fontWeights.medium,
                    }}
                    color={hasTitle() ? statusColor() : C.text}
                  />
                </View>
              </View>
            );

            return (
              <ContextMenu
                disabled={dragging() !== null || (!canReference() && !props.open)}
                offset={4}
                margin={8}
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
            );
          }}
        </Each>
        <If when={props.workers().length > DEFAULT_VISIBLE_WORKER_PILLS}>
          <Button
            accessibilityLabel={toggleLabel()}
            tooltip={textTooltip(toggleLabel)}
            onPress={() => expanded.set(!expanded())}
            style={{
              height: platform.idiom === 'terminal' ? undefined : 26,
              paddingHorizontal: 8,
              paddingVertical: platform.idiom === 'terminal' ? 2 : 0,
              borderRadius: radius(platform.idiom === 'terminal' ? 6 : PILL),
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
              {expanded() ? tr('Collapse tasks') : `+${hiddenCount()}`}
            </Text>
          </Button>
        </If>
      </View>
      <If when={dragging() !== null}>
        {(() => {
          const current = () => dragging()!;
          const marker = () => workerMarker(current().worker.activity);
          return (
            <Overlay
              style={[
                {
                  position: 'absolute',
                  left: Math.max(8, current().pageX - GHOST_OFFSET_X),
                  top: Math.max(8, current().pageY - GHOST_OFFSET_Y),
                },
                { pointerEvents: 'none' },
              ]}
            >
              <View
                style={{
                  ...floatingStyle(),
                  borderRadius: radius(PILL),
                  borderColor: current().overComposer ? C.accent : C.line,
                  paddingHorizontal: 10,
                  paddingVertical: 5,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  maxWidth: 220,
                }}
              >
                <Icon
                  name={current().overComposer ? 'reply' : marker().name}
                  size={13}
                  color={current().overComposer ? C.accentText : marker().color}
                />
                <Text
                  style={[
                    {
                      ...captionTextStyle,
                      fontWeight: fontWeights.medium,
                      color: current().overComposer ? C.accentText : C.text,
                      flexShrink: 1,
                      minWidth: 0,
                    },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {current().shortLabel}
                </Text>
              </View>
            </Overlay>
          );
        })()}
      </If>
    </If>
  );
}
