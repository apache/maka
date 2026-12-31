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
  batch,
  cleanup,
  computed,
  createAnimatedValue,
  Easing,
  effect,
  keymap,
  lifecycle,
  List,
  platform,
  Storage,
  reduceMotion,
  Scroll,
  type ScrollRef,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type InputRef,
  type JSX,
  type ListRef,
  type Signal,
  type ViewRef,
} from 'nsh';
import { Checkbox, Menu, MenuItem, MenuSeparator, Presence, TextView } from 'nsh/base';
import { ConversationFindBar } from './ConversationFindBar';
import { createConversationFindController } from './conversationFindController';
import {
  findQueryRanges,
  RowFindSegmentCache,
  type RemoteFindMatch,
  type SearchableSegment,
} from './conversationFindCore';
import { withRoomInvitations } from './RoomInviteCard';
import { roomInlineSegments } from './roomMessage';
import { markdownExtensions } from './SpecView';
import { splitSpecMarkdown } from './spec/session.ts';
import { host as nativeHost } from 'maka/host';
import { ChoiceIndicator } from './ChoiceIndicator';
import { draftWriteQueue } from './draftWriteQueue';
import { openRoomJoin } from './roomInviteNavigation';
import { appUpdater } from './appUpdater';
import type {
  AgentCreated,
  AgentRoomHistoryPage,
  AgentRoomMember,
  AgentRoomMessage,
  AgentSession,
  AgentSessionChanged,
  AgentWorkspaceSelection,
  HistoryPosition,
  QuoteRef,
  StageActiveContext,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { RoomDirectory } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { createBrowsing } from './browsing';
import {
  clearSessionReadingPosition,
  isMissingHistoryAnchorError,
  isRoomReadingPositionKnown,
  isTransientHistoryReadError,
  loadRoomReadingPosition,
  peekRoomReadingPosition,
  saveSessionReadingPosition,
  type RoomReadingPosition,
} from './sessionScrollPosition';
import {
  createSessionHistoryCache,
  EMPTY_HOT_POOL,
  evictHotSession,
  evictRevealSession,
  expireRevealGrace,
  hotSessionPoolLimit,
  INITIAL_REVEAL_STATE,
  markRevealReady,
  REVEAL_GRACE_MS,
  selectRevealSession,
  sessionSlotPresentation,
  touchHotSession,
  type HotSessionPool,
  type SessionHistoryCache,
  type SessionRevealState,
} from '../../../../plugins/agent/conversations/ui/sessionPoolCore';
import { dedupePromptHistory } from './promptHistory';
import { HostProvider, searchRoomAgents, searchSessions, type Host, type Output } from './host';
import { EmptyStateCard, InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { toast } from './toastStore';
import { SettingsSwitchControl } from './SettingsPage';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import { tr } from './locale';
import { isObservationCancelled } from './text';
import {
  animateDisclosure,
  Button,
  durations,
  easeOut,
  ActionButton,
  bodyTextStyle,
  C,
  captionTextStyle,
  controlStyle,
  dropdownMotionProps,
  floatingStyle,
  Header,
  inspectorLayoutTransition,
  inspectorPanelMotionProps,
  inputBorderRadius,
  inputTextStyle,
  isTouchIdiom,
  layered,
  lineWidth,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  motion,
  PILL,
  quietFocusStyle,
  radius,
  roomComposerColumnStyle,
  sectionHeaderTextStyle,
  sidebarLabelStyle,
  sidebarSelectedRowStyle,
  sidebarSelectedUsesSheet,
  singleLineText,
  stateLayer,
  SubtleNumber,
  textTooltip,
  type BrowserHeader,
  fontWeights,
  fontSizes,
} from './ui';
import { CONTROL_RADIUS } from './sideCardLayout';
import { sidebarRowHeight } from './chrome';
import { WorkspacePicker } from './WorkspacePicker';
import { ContextMenu, Input } from './Workbench';
import { ModalDialog, DialogHeader, DialogFooter, hasOpenModalSurface } from './ModalDialog';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { sessionIdFromLink } from './skillTokenText';
import { ImageViewer } from './ImageViewer';
import {
  BodyImageGalleryProvider,
  createActiveSegmentMemo,
  createBodyImageGallery,
} from './bodyImageGallery';
import { buildBodyImageDescriptors, type BodyImageMessageInput } from './bodyImageGalleryCore';
import type { AttachmentFilePreview } from './Attachments';
import type { ImagePreview } from './ImageThumbnail';
import {
  RoomComposer,
  type RoomComposerHandle,
  type RoomComposerPromptAction,
} from './RoomComposer';
import { SidebarFoldRow, SidebarSectionChevron } from './SidebarFoldRow';
import {
  assignIdentityColors,
  identityColor,
  type IdentityColors,
  SidebarRoomTile,
  SIDEBAR_STATUS_SLOT,
  SidebarStatusMark,
} from './SidebarStatusMark';
import { RoomSeats } from './RoomAvatar';
import { RoomMessageRow } from './RoomMessageRow';
import { RoomRemovalDialog, type RoomRemoval } from './RoomRemovalDialog';
import { exportMessageFromRoomMessage } from './messageExport';
import {
  countSelectedExportables,
  isRoomMessageExportable,
  selectOrderedExportables,
} from './messageExportSelectionCore';
import { createMessageBatchExportController, MessageSelectionBar } from './MessageSelectionBar';
import { currentTimeZone, useLocalDayClock } from './localDayClock';
import { dayLabel } from './TimelineDividers';
import { resolveRoomVisit, type RoomVisitMessage } from './timelineMarksCore';
import {
  RoomEmptySeating,
  RoomHeaderControls,
  RoomInspectorPane,
  RoomMembersModal,
  RoomWorkingFooter,
  type RoomInspectorTab,
} from './RoomPanels';
import {
  RoomScheduleEditorModal,
  RoomSchedulesDialog,
  useRoomScheduleCount,
  useRoomSchedules,
} from './RoomSchedules';

import { CreateRoomSpaceSelector, RoomSpacesModal, RoomSpaceStage } from './RoomSpacePicker';
import {
  CHAT_PACKAGE,
  buildInitialRoomLayout,
  defaultChatLayout,
  hasChatSpace,
  loadInstalledRoomSpaces,
  normalizeRoomLayout,
  parseRoomCreateDraft,
  planRoomMessageReveal,
  primarySpaceBinding,
  roomCreateDraftKey,
  serializeRoomCreateDraft,
  switchPrimarySpace,
  type InstalledRoomSpaceOption,
  type RoomCreateDraft,
  type RoomLayout,
} from './roomSpacesCore';
import {
  roomDayKey,
  applyRoomWatchUpdate,
  canHydrateRoomTailFromCache,
  estimateRoomHistoryPageChars,
  resolveRoomTimelineInitialSurface,
  shouldOpenRoomAtUnread,
  createSerialQueue,
  isSameDayGroupContinuation,
  formatGuestMemberLabel,
  formatInlineMention,
  roomAuthorSession,
  guestMember,
  isOwnRoomMessage,
  roomMemberId,
  roomSeatId,
  roomOwnerLabel,
  qualifiedRoomSession,
  roomRootLabel,
  roomResult,
  workspaceTailName,
  type RoomLink,
  type RoomWatchState,
} from './roomMessage';
import { motionEnabled, ROOM_SPRING } from './roomMotion';

type JoinedRoom = Output<'agent', 'joinedRooms'>['rooms'][number];
type RoomManageOutput = Output<'agent', 'roomManage'>;
const reasonText = (reason: unknown) => (reason instanceof Error ? reason.message : String(reason));

async function setRoomMuted(host: Host, sessionId: string, muted: boolean) {
  const result = roomResult<RoomManageOutput>(
    (
      await host.control('roomManage', {
        sessionId,
        action: { kind: 'set_muted', muted },
      })
    ).reply,
  );
  if (result.kind !== 'muted_updated') throw new Error(result.kind);
  return result.muted;
}

const SENDING_PLACEHOLDER: AgentRoomMessage = {
  id: 'sending',
  sequence: 0,
  at: 0,
  author: { kind: 'human' },
  content: { text: '', attachments: [] },
  mentions: [],
  deliveries: [],
};

type RoomSessionMeta = Output<'agent', 'sessionMetadata'>['sessions'][number];

export function createRoomPeople(host: Pick<Host, 'query'>, directory?: RoomDirectory) {
  const known = signal(new Map<string, AgentSession>());
  const knownMeta = signal(new Map<string, RoomSessionMeta>());
  const participants = signal(new Map<string, AgentRoomMember>());
  const unavailableIds = new Set<string>();
  const resolvingRemote = new Set<string>();
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const remember = (sessions: AgentSession[]) => {
    if (!alive || sessions.length === 0) return;
    known.set(new Map([...known(), ...sessions.map((session) => [session.id, session] as const)]));
  };

  const rememberMeta = (items: readonly { id: string; meta: RoomSessionMeta }[]) => {
    if (!alive || items.length === 0) return;
    const next = new Map(knownMeta());
    for (const item of items) next.set(item.id, item.meta);
    knownMeta.set(next);
  };

  const forgetMeta = (id: string) => {
    if (!alive || !knownMeta().has(id)) return;
    const next = new Map(knownMeta());
    next.delete(id);
    knownMeta.set(next);
  };

  const rememberParticipants = (items: readonly AgentRoomMember[]) => {
    if (!alive || items.length === 0) return;
    const next = new Map(participants());
    for (const item of items) {
      next.set(roomMemberId(item), item);
      if (item.unavailable) unavailableIds.add(roomMemberId(item));
    }
    participants.set(next);
  };

  return {
    known,
    knownMeta,
    participants,
    remember,
    rememberMeta,
    forgetMeta,
    rememberParticipants,
    name: (id: string) => {
      const remote = qualifiedRoomSession(id);
      if (remote) {
        const p = participants().get(id);
        const title =
          (p ? (p.unavailable ? tr('Deleted session') : p.title) : '') ||
          known().get(id)?.title ||
          knownMeta().get(id)?.title ||
          tr('Untitled conversation');
        return (
          title + ' · ' + (p?.rootName || roomRootLabel(directory?.roots() ?? [], remote.rootId))
        );
      }
      const p = participants().get(id);
      if (p) return p.unavailable ? tr('Deleted session') : p.title;
      return (
        known().get(id)?.title ??
        knownMeta().get(id)?.title ??
        (unavailableIds.has(id) ? tr('Deleted session') : id)
      );
    },
    async resolveNames(ids: string[]) {
      const localMissing: string[] = [];
      const remoteByRoot = new Map<string, { id: string; sessionId: string }[]>();
      for (const id of new Set(ids)) {
        if (known().has(id) || knownMeta().has(id) || unavailableIds.has(id) || guestMember(id))
          continue;
        const remote = qualifiedRoomSession(id);
        if (!remote) {
          if (!participants().has(id)) localMissing.push(id);
          continue;
        }
        if (
          participants().get(id)?.title ||
          resolvingRemote.has(id) ||
          !directory
            ?.roots()
            .some(
              (root) =>
                root.rootId === remote.rootId && root.connected && root.endpoints.includes('agent'),
            )
        )
          continue;
        resolvingRemote.add(id);
        const list = remoteByRoot.get(remote.rootId) ?? [];
        list.push({ id, sessionId: remote.sessionId });
        remoteByRoot.set(remote.rootId, list);
      }
      if (localMissing.length === 0 && remoteByRoot.size === 0) return;

      const resolved: { id: string; meta: RoomSessionMeta }[] = [];
      const tasks: Promise<void>[] = [];

      if (localMissing.length > 0) {
        tasks.push(
          (async () => {
            const found = new Map<string, RoomSessionMeta>();
            try {
              for (let i = 0; i < localMissing.length; i += 128) {
                const page = await host.query('agent', 'sessionMetadata', {
                  sessionIds: localMissing.slice(i, i + 128),
                });
                for (const item of page.sessions) found.set(item.id, item);
              }
            } catch {
              return;
            }
            for (const id of localMissing) {
              const item = found.get(id);
              if (item) resolved.push({ id, meta: item });
              else unavailableIds.add(id);
            }
          })(),
        );
      }

      for (const [rootId, items] of remoteByRoot) {
        tasks.push(
          (async () => {
            try {
              const rows = await directory!.sessionMetadata(
                rootId,
                items.map((item) => item.sessionId),
              );
              const byId = new Map(rows.map((row) => [row.id, row] as const));
              for (const item of items) {
                const row = byId.get(item.sessionId);
                if (row) resolved.push({ id: item.id, meta: row });
              }
            } catch {
              // Ignore transient remote root errors.
            } finally {
              for (const item of items) resolvingRemote.delete(item.id);
            }
          })(),
        );
      }

      await Promise.all(tasks);
      if (!alive) return;
      rememberMeta(resolved);
    },
    async searchSessions(query: string) {
      const [rooms, conversations] = await Promise.all([
        searchSessions(host, 'room', query),
        searchRoomAgents((input) => host.query('agent', 'list', input), query),
      ]);
      const found = [...rooms, ...conversations].filter((session) => !session.incognito);
      remember(found);
      return found;
    },
  };
}

type RoomRow = AgentSession | JoinedRoom;
const roomId = (room: RoomRow) => ('membershipId' in room ? room.sessionId : room.id);
// The half row at the end shows that the list goes on, so a list one row longer is shown whole.
const ROOM_ROWS = 6.5;

export function createRoomWorkspace(options: {
  deploymentRevision?: () => number | undefined;
  directory?: RoomDirectory;
  host: Host;
  selected(): string | null;
  selectRoom(id: string | null): boolean;
  confirmLeaveSession?(id: string, current?: () => boolean): Promise<boolean>;
  agentSession(): string | null;
  active(): boolean;
  visible(): boolean;
  /** The app and its window are in front, so what the user sees counts as read. */
  foreground(): boolean;
  activeStageContext?(sessionId: string): StageActiveContext | null;
  browser(): BrowserHeader;
  excludedRoomIds?(): readonly string[];
  inspecting?(): string | null;
  closeNavigation(): void;
  openAgent(id: string): void;
  toggleAgent?(id: string): void;
  openRoom(id: string): void;
  openBeside?(id: string): void;
  openLink(sessionId: string, target: string, restoreFocus: () => boolean): Promise<void>;
  openAttachment?(attachment: AttachmentFilePreview): void;
}) {
  const host = options.host;
  const browser = createBrowsing(host, 'room', { onRevision: () => loadJoined() });
  const showRoomsLoading = delayed(browser.loading, LOADING_DELAY_MS);
  const selected = options.selected;
  const {
    known,
    knownMeta,
    remember,
    rememberMeta,
    forgetMeta,
    rememberParticipants,
    name,
    resolveNames,
    searchSessions,
  } = createRoomPeople(host, options.directory);
  const local = Boolean(host.rootId) && platform.os !== 'web' && host.rootId === nativeHost.rootId;
  const joined = signal(new Map<string, JoinedRoom>());
  const joinedError = signal('');
  const leaving = signal<JoinedRoom | null>(null);
  const archive = signal(false);
  const info = signal<RoomRow | null>(null);
  const expanded = signal(true);
  const error = signal('');

  const creating = signal(false);
  const createTitle = signal('');
  const createTopic = signal('');
  const createWorkspace = signal<AgentWorkspaceSelection | null>(null);
  const createWorkspaceLabel = signal('');
  const choosingWorkspace = signal(false);
  const createBusy = signal(false);
  const installedRoomSpaces = signal<InstalledRoomSpaceOption[]>([]);
  const createSpace = signal<InstalledRoomSpaceOption | null>(null);
  const createIncludeChat = signal(true);
  const createDirty = signal(false);
  const createWorkspaceChanged = signal(false);
  const createSaving = signal(false);
  const createDraft = signal<RoomCreateDraft | null>(null);
  const refreshInstalledSpaces = async (
    generation: number,
  ): Promise<{ spaces: InstalledRoomSpaceOption[] } | { error: string }> => {
    try {
      const spaces = await loadInstalledRoomSpaces(host);
      if (alive && generation === navigation) installedRoomSpaces.set(spaces);
      return { spaces };
    } catch (reason) {
      return { error: reasonText(reason) };
    }
  };
  const renaming = signal<AgentSession | null>(null);
  let renameInput: InputRef | undefined;
  let createInput: InputRef | undefined;
  const renameTitle = signal('');
  const removing = signal<AgentSession | null>(null);
  const composers = new Map<string, RoomComposerHandle>();
  const findHandlers = new Map<string, () => boolean>();
  let alive = true;
  let navigation = 0;
  const createDraftStorageKey = () => roomCreateDraftKey(host.rootId);
  const clearCreateDraftStorage = () =>
    Storage.removeItem(createDraftStorageKey()).catch((reason) => {
      console.warn('Could not clear room draft:', reason);
    });
  let createDraftHydration: Promise<void> = Promise.resolve();
  const shown = () => options.active() && options.visible();
  const currentRoomId = () => (options.active() ? selected() : null);
  const activeComposer = () => {
    const id = currentRoomId();
    return id ? (composers.get(id) ?? null) : null;
  };
  const report = (reason: unknown) => {
    toast.show({ tone: 'danger', message: reasonText(reason) });
  };
  createDraftHydration = (async () => {
    try {
      const raw = await Storage.getItem(createDraftStorageKey());
      if (!alive || !raw) return;
      const saved = parseRoomCreateDraft(raw, host.rootId);
      if (saved) createDraft.set(saved);
      else void clearCreateDraftStorage();
    } catch (reason) {
      console.warn('Could not read room draft:', reason);
    }
  })();

  const historyCache = createSessionHistoryCache<AgentRoomHistoryPage>();
  const hotPool = signal<HotSessionPool>(EMPTY_HOT_POOL);
  const readyRooms = new Set<string>();
  const revealState = signal<SessionRevealState>(INITIAL_REVEAL_STATE);
  const poolLimit = signal(hotSessionPoolLimit(platform.idiom, false));
  const seenRoomRevisions = new Map<string, number>();
  const mountedGuestMemberships = new Map<string, string>();
  let revealGraceTimer: ReturnType<typeof setTimeout> | undefined;
  let hoverPrefetchTimer: ReturnType<typeof setTimeout> | undefined;

  const clearRevealGrace = () => {
    if (revealGraceTimer !== undefined) {
      clearTimeout(revealGraceTimer);
      revealGraceTimer = undefined;
    }
  };
  const cancelHoverPrefetch = () => {
    if (hoverPrefetchTimer !== undefined) {
      clearTimeout(hoverPrefetchTimer);
      hoverPrefetchTimer = undefined;
    }
  };
  const evictMountedRoom = (id: string) => {
    readyRooms.delete(id);
    seenRoomRevisions.delete(id);
    mountedGuestMemberships.delete(id);
    historyCache.invalidate(id);
    const prevPool = untracked(hotPool);
    const nextPool = evictHotSession(prevPool, id);
    if (nextPool !== prevPool) {
      composers.delete(id);
      hotPool.set(nextPool);
    }
    const prevReveal = untracked(revealState);
    const nextReveal = evictRevealSession(prevReveal, id);
    if (nextReveal !== prevReveal) {
      clearRevealGrace();
      revealState.set(nextReveal);
    }
  };
  const markRoomVisualReady = (id: string) => {
    if (!alive) return;
    readyRooms.add(id);
    const prev = untracked(revealState);
    const next = markRevealReady(prev, id);
    if (next !== prev) {
      clearRevealGrace();
      revealState.set(next);
    }
  };

  const prefetchRoom = (id: string) => {
    if (!alive) return;
    if (id === untracked(currentRoomId)) return;
    if (options.excludedRoomIds?.().includes(id)) return;
    if (untracked(hotPool).mounted.includes(id)) return;
    if (qualifiedRoomSession(id) && !untracked(joined).has(id)) return;
    void loadRoomReadingPosition(id).catch(() => {});
    const peeked = peekRoomReadingPosition(id);
    if (peeked && !peeked.nearTail) return;
    void historyCache
      .prefetch(
        id,
        'room',
        async () => {
          const result = await host.query('agent', 'history', {
            sessionId: id,
            position: { kind: 'tail' },
          });
          if (result.kind !== 'room') throw new Error('Expected Room history.');
          return result.page;
        },
        estimateRoomHistoryPageChars,
      )
      .catch((reason) => console.warn('Room history prefetch failed:', reason));
  };
  const schedulePrefetchRoom = (id: string) => {
    cancelHoverPrefetch();
    if (!alive || id === untracked(currentRoomId)) return;
    hoverPrefetchTimer = setTimeout(() => {
      hoverPrefetchTimer = undefined;
      if (alive && id !== untracked(currentRoomId)) prefetchRoom(id);
    }, 80);
  };
  const prefetchRoomNow = (id: string) => {
    cancelHoverPrefetch();
    if (!alive || id === untracked(currentRoomId)) return;
    prefetchRoom(id);
  };

  effect(() => {
    const sessions = browser.sessions();
    untracked(() => {
      remember(sessions);
      if (sessions.length === 0) return;
      const live = new Map(sessions.map((session) => [session.id, session]));
      for (const id of seenRoomRevisions.keys()) {
        if (!live.has(id)) seenRoomRevisions.delete(id);
      }
      for (const session of sessions) {
        const prevRevision = seenRoomRevisions.get(session.id);
        if (prevRevision !== undefined && session.revision > prevRevision) {
          historyCache.invalidate(session.id);
        }
        seenRoomRevisions.set(session.id, session.revision);
      }
      const activeId = currentRoomId();
      for (const id of hotPool().mounted) {
        if (id === activeId || qualifiedRoomSession(id)) continue;
        const session = live.get(id);
        if (session?.archived) evictMountedRoom(id);
      }
    });
  });
  effect(() => {
    const guestMap = joined();
    untracked(() => {
      for (const id of hotPool().mounted) {
        if (!qualifiedRoomSession(id)) continue;
        const membership = guestMap.get(id)?.membershipId;
        const mountedMembership = mountedGuestMemberships.get(id);
        if (!membership) {
          evictMountedRoom(id);
        } else if (mountedMembership !== undefined && membership !== mountedMembership) {
          // Guest rejoined with a fresh membershipId: mountKey changes so <Each> remounts cleanly.
          mountedGuestMemberships.set(id, membership);
          readyRooms.delete(id);
          historyCache.invalidate(id);
        }
      }
    });
  });
  effect(() => {
    const activeId = currentRoomId();
    const guestMap = joined();
    const excluded = new Set(options.excludedRoomIds?.() ?? []);
    const limit = poolLimit();
    let currentPool = untracked(hotPool);
    let prevReveal = untracked(revealState);
    for (const excludedId of excluded) {
      if (currentPool.mounted.includes(excludedId)) {
        readyRooms.delete(excludedId);
        mountedGuestMemberships.delete(excludedId);
        historyCache.invalidate(excludedId);
        currentPool = evictHotSession(currentPool, excludedId);
        prevReveal = evictRevealSession(prevReveal, excludedId);
      }
    }
    const mountTarget =
      activeId !== null &&
      !excluded.has(activeId) &&
      (!qualifiedRoomSession(activeId) || guestMap.has(activeId))
        ? activeId
        : null;
    const canHoldPrevious =
      limit > 1 &&
      mountTarget !== null &&
      prevReveal.presented !== null &&
      currentPool.mounted.includes(prevReveal.presented);
    const nextReady = mountTarget !== null && readyRooms.has(mountTarget);
    const nextReveal = selectRevealSession(prevReveal, mountTarget, nextReady, canHoldPrevious);
    revealState.set(nextReveal);
    const pinnedIds = new Set<string>();
    if (mountTarget !== null) pinnedIds.add(mountTarget);
    if (nextReveal.presented !== null) pinnedIds.add(nextReveal.presented);
    const { pool: nextPool, evicted } = touchHotSession(
      currentPool,
      mountTarget,
      limit,
      undefined,
      pinnedIds,
    );
    for (const dropped of evicted) {
      readyRooms.delete(dropped);
      mountedGuestMemberships.delete(dropped);
    }
    if (mountTarget !== null) {
      const membership = guestMap.get(mountTarget)?.membershipId;
      if (membership !== undefined) mountedGuestMemberships.set(mountTarget, membership);
    }
    hotPool.set(nextPool);
    clearRevealGrace();
    if (mountTarget !== null && nextReveal.presented !== mountTarget) {
      revealGraceTimer = setTimeout(() => {
        revealGraceTimer = undefined;
        if (!alive) return;
        const current = untracked(revealState);
        const expired = expireRevealGrace(current, mountTarget);
        if (expired !== current) revealState.set(expired);
      }, REVEAL_GRACE_MS);
    }
  });
  cleanup(() => {
    alive = false;
    navigation++;
    clearRevealGrace();
    cancelHoverPrefetch();
    readyRooms.clear();
    seenRoomRevisions.clear();
    mountedGuestMemberships.clear();
    composers.clear();
    historyCache.clear();
  });

  let joinedRevision = 0;
  const joinedLoading = signal(false);
  const refreshJoined = async (revision: number) => {
    joinedLoading.set(true);
    try {
      const { rooms } = await host.query('agent', 'joinedRooms', {});
      if (!alive || revision !== joinedRevision) return;
      const next = new Map(rooms.map((room) => [room.sessionId, room]));
      const id = currentRoomId();
      if (id && qualifiedRoomSession(id) && !next.has(id)) options.selectRoom(null);
      joined.set(next);
      joinedError.set('');
    } finally {
      if (alive && revision === joinedRevision) joinedLoading.set(false);
    }
  };
  const loadJoined = () => {
    const revision = ++joinedRevision;
    void refreshJoined(revision).catch((reason) => {
      if (alive && revision === joinedRevision) joinedError.set(reasonText(reason));
    });
  };
  effect(() => {
    const id = currentRoomId();
    if (id) expanded.set(true);
    if (joinedRevision > 0 && id && qualifiedRoomSession(id) && !untracked(joined).has(id))
      loadJoined();
  });

  const title = () => {
    const id = selected();
    return (
      (id
        ? (joined().get(id)?.title ?? known().get(id)?.title ?? knownMeta().get(id)?.title)
        : undefined) ?? tr('Rooms')
    );
  };

  const canLeave = async (id: string) => {
    const generation = navigation;
    const current = () => alive && generation === navigation && selected() === id;
    if (
      !qualifiedRoomSession(id) &&
      options.confirmLeaveSession &&
      !(await options.confirmLeaveSession(id, current))
    )
      return false;
    return current();
  };
  const open = async (id: string | null) => {
    const generation = ++navigation;
    try {
      if (id && qualifiedRoomSession(id)) {
        if (!joined().has(id)) await refreshJoined(++joinedRevision);
        if (!joined().has(id)) return false;
      } else if (id && !known().has(id) && !knownMeta().has(id)) await resolveNames([id]);
      if (!alive || generation !== navigation) return false;
      const origin = selected();
      if (origin && origin !== id && (!(await canLeave(origin)) || generation !== navigation))
        return false;
      if (!options.selectRoom(id)) return false;
      error.set('');
      options.closeNavigation();
      return true;
    } catch (reason) {
      if (alive) report(reason);
      return false;
    }
  };

  const saveCreateDraft = (): RoomCreateDraft | null => {
    if (!createDirty()) return null;
    const meaningful =
      Boolean(createTitle().trim()) ||
      Boolean(createTopic().trim()) ||
      createWorkspaceChanged() ||
      createSpace() !== null;
    if (!meaningful) {
      createDraft.set(null);
      return null;
    }
    const draft: RoomCreateDraft = {
      title: createTitle(),
      topic: createTopic(),
      workspace: createWorkspace(),
      workspaceLabel: createWorkspaceLabel(),
      space: createSpace(),
      includeChat: createIncludeChat(),
    };
    createDraft.set(draft);
    return draft;
  };

  const closeCreate = () => {
    if (createBusy() || createSaving()) return;
    if (!createDirty()) {
      creating.set(false);
      return;
    }
    const draft = saveCreateDraft();
    if (!draft) {
      createDirty.set(false);
      createWorkspaceChanged.set(false);
      void clearCreateDraftStorage();
      creating.set(false);
      return;
    }
    createSaving.set(true);
    error.set('');
    void Storage.setItem(
      createDraftStorageKey(),
      serializeRoomCreateDraft(host.rootId, draft),
    ).then(
      () => {
        if (!alive) return;
        createSaving.set(false);
        createDirty.set(false);
        createWorkspaceChanged.set(false);
        toast.show({
          id: 'room.new.draft-saved',
          tone: 'info',
          message: tr('Draft saved'),
        });
        creating.set(false);
      },
      (reason) => {
        if (!alive) return;
        createSaving.set(false);
        console.warn('Could not save room draft:', reason);
        error.set(tr('Could not save the draft.'));
      },
    );
  };

  const newRoom = async () => {
    await createDraftHydration;
    if (!alive) return;
    const generation = ++navigation;
    options.closeNavigation();
    error.set('');
    const loadedSpaces = await refreshInstalledSpaces(generation);
    if (!alive || generation !== navigation) return;
    const spaces = 'spaces' in loadedSpaces ? loadedSpaces.spaces : null;
    if ('error' in loadedSpaces) error.set(loadedSpaces.error);
    createDirty.set(false);
    createWorkspaceChanged.set(false);
    const draft = createDraft();
    if (draft) {
      const restored = draft.space;
      const restoredSpace =
        restored && spaces
          ? (spaces.find(
              (space) =>
                space.packageId === restored.packageId && space.spaceId === restored.spaceId,
            ) ?? null)
          : restored;
      if (spaces === null && restoredSpace) {
        const options = installedRoomSpaces();
        if (
          !options.some(
            (space) =>
              space.packageId === restoredSpace.packageId &&
              space.spaceId === restoredSpace.spaceId,
          )
        )
          installedRoomSpaces.set([...options, restoredSpace]);
      }
      createTitle.set(draft.title);
      createTopic.set(draft.topic);
      createWorkspace.set(draft.workspace);
      createWorkspaceLabel.set(draft.workspaceLabel);
      createSpace.set(restoredSpace);
      createIncludeChat.set(draft.includeChat);
      choosingWorkspace.set(false);
      creating.set(true);
      return;
    }
    createTitle.set('');
    createTopic.set('');
    createSpace.set(null);
    createIncludeChat.set(true);
    const currentAgent = options.agentSession();
    const currentId = currentRoomId();
    const currentRoom = currentId ? known().get(currentId) : undefined;
    const currentRoomPath =
      currentRoom?.workspace.path ??
      (currentId ? (knownMeta().get(currentId)?.workspacePath ?? undefined) : undefined);
    if (currentId && currentRoomPath) {
      createWorkspace.set({ kind: 'session', sessionId: currentId });
      createWorkspaceLabel.set(workspaceTailName(currentRoomPath));
    } else if (currentAgent) {
      const existingPath =
        known().get(currentAgent)?.workspace.path ?? knownMeta().get(currentAgent)?.workspacePath;
      createWorkspace.set({ kind: 'session', sessionId: currentAgent });
      createWorkspaceLabel.set(existingPath ? workspaceTailName(existingPath) : '');
      if (!existingPath) {
        void host
          .query('agent', 'sessionMetadata', { sessionIds: [currentAgent] })
          .then(({ sessions }) => {
            const meta = sessions[0];
            if (!meta) return;
            const workspace = createWorkspace();
            if (
              alive &&
              creating() &&
              workspace?.kind === 'session' &&
              workspace.sessionId === currentAgent
            ) {
              rememberMeta([{ id: currentAgent, meta }]);
              if (!createWorkspaceLabel() && meta.workspacePath)
                createWorkspaceLabel.set(workspaceTailName(meta.workspacePath));
            }
          })
          .catch((reason) => {
            if (alive && creating()) error.set(reasonText(reason));
          });
      }
    } else {
      createWorkspace.set(null);
      createWorkspaceLabel.set('');
    }
    choosingWorkspace.set(false);
    creating.set(true);
  };

  const create = async (workspace: AgentWorkspaceSelection) => {
    if (createBusy() || !createTitle().trim()) return;
    createBusy.set(true);
    error.set('');
    try {
      const selectedSpace = createSpace();
      const layout = selectedSpace
        ? buildInitialRoomLayout(selectedSpace, createIncludeChat())
        : undefined;
      const observed = await host.control('create', {
        kind: 'room',
        title: createTitle().trim(),
        labels: [],
        workspace,
        ...(layout ? { layout } : {}),
      });
      const result = roomResult<AgentCreated>(observed.reply);
      if (result.kind !== 'created') throw new Error(result.kind);
      const topic = createTopic().trim();
      if (topic) {
        try {
          roomResult(
            (
              await host.control('roomManage', {
                sessionId: result.session.id,
                action: { kind: 'set_topic', topic },
              })
            ).reply,
          );
        } catch (reason) {
          report(reason);
        }
      }
      if (!alive) return;
      remember([result.session]);
      void clearCreateDraftStorage();
      batch(() => {
        createDraft.set(null);
        createDirty.set(false);
        createWorkspaceChanged.set(false);
        creating.set(false);
        choosingWorkspace.set(false);
      });
      options.openRoom(result.session.id);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const submitCreate = async () => {
    const ws = createWorkspace();
    if (ws) await create(ws);
    else choosingWorkspace.set(true);
  };

  const rename = async () => {
    const session = renaming();
    const next = renameTitle().trim();
    if (!session || !next || createBusy()) return;
    createBusy.set(true);
    error.set('');
    try {
      const result = roomResult<{ kind: string; session?: AgentSession; reason?: string }>(
        (
          await host.control('metadata', {
            sessionId: session.id,
            expectedRevision: session.revision,
            title: next,
            labels: session.labels,
            pinned: session.pinned,
          })
        ).reply,
      );
      if (!result.session) throw new Error(result.reason ?? result.kind);
      remember([result.session]);
      renaming.set(null);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const togglePinRoom = async (session: AgentSession) => {
    if (createBusy()) return;
    createBusy.set(true);
    error.set('');
    try {
      const result = roomResult<{ kind: string; session?: AgentSession; reason?: string }>(
        (
          await host.control('metadata', {
            sessionId: session.id,
            expectedRevision: session.revision,
            title: session.title,
            labels: session.labels,
            pinned: !session.pinned,
          })
        ).reply,
      );
      if (!result.session) throw new Error(result.reason ?? result.kind);
      remember([result.session]);
    } catch (reason) {
      if (alive) report(reason);
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const archiveSession = async (
    session: AgentSession,
    action: 'archive' | 'restore' = 'archive',
  ) => {
    const result = roomResult<AgentSessionChanged>(
      (
        await host.control('changeSession', {
          sessionId: session.id,
          expectedRevision: session.revision,
          action,
        })
      ).reply,
    );
    if (result.kind !== 'changed') throw new Error(result.kind);
    remember([result.session]);
    return result.session;
  };

  const changeRoomArchive = async (session: AgentSession) => {
    if (createBusy()) return;
    createBusy.set(true);
    try {
      if (session.archived) {
        await archiveSession(session, 'restore');
        return;
      }
      if (currentRoomId() === session.id && !(await canLeave(session.id))) return;
      const archived = await archiveSession(session);
      if (!alive) return;
      evictMountedRoom(session.id);
      if (currentRoomId() === session.id) options.selectRoom(null);
      toast.show({
        message: tr('Archived “{title}”', { title: archived.title }),
        actions: [
          {
            label: tr('Undo'),
            onPress: () => void archiveSession(archived, 'restore').catch(report),
          },
        ],
      });
    } catch (reason) {
      if (alive) report(reason);
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const markRead = async (session: AgentSession) => {
    const { reply } = await host.control('markRead', {
      sessionId: session.id,
      messageId: session.tailMessageId,
    });
    const result = roomResult<Output<'agent', 'markRead'>>(reply);
    if (result.kind === 'rejected')
      throw new Error(tr('Read confirmation rejected: {reason}', { reason: result.reason }));
    remember([result.session]);
  };

  const markMuted = async (session: AgentSession, muted: boolean) => {
    await setRoomMuted(host, session.id, muted);
  };

  const remove = async (removal: RoomRemoval) => {
    const session = removing();
    if (!session || createBusy()) return;
    createBusy.set(true);
    error.set('');
    try {
      if (currentRoomId() === session.id && !(await canLeave(session.id))) return;
      const result = roomResult<AgentSessionChanged>(
        (
          await host.control('changeSession', {
            sessionId: session.id,
            expectedRevision: session.revision,
            ...removal,
          })
        ).reply,
      );
      if (result.kind !== 'removed') throw new Error(result.kind);
      evictMountedRoom(session.id);
      if (alive && currentRoomId() === session.id) options.selectRoom(null);
      clearSessionReadingPosition(session.id);
      const sessions = new Map(known());
      sessions.delete(session.id);
      known.set(sessions);
      forgetMeta(session.id);
      removing.set(null);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const askLeave = (room: JoinedRoom) => {
    options.closeNavigation();
    error.set('');
    archive.set(false);
    leaving.set(room);
  };

  const leave = async () => {
    const room = leaving();
    if (!room || createBusy()) return;
    const { sessionId, membershipId } = room;
    createBusy.set(true);
    error.set('');
    try {
      if (currentRoomId() === sessionId) await activeComposer()?.flush();
      roomResult(
        (
          await host.control('leaveRoom', {
            sessionId,
            ...(archive() ? { archiveAgent: true } : {}),
          })
        ).reply,
      );
      joinedRevision++;
      evictMountedRoom(sessionId);
      if (alive && currentRoomId() === sessionId) options.selectRoom(null);
      const remaining = new Map(joined());
      remaining.delete(sessionId);
      joined.set(remaining);
      leaving.set(null);
      clearSessionReadingPosition(sessionId);
      const roomDraftKey = 'maka.room.draft.' + membershipId;
      await draftWriteQueue.drain(host, roomDraftKey).catch(() => {});
      draftWriteQueue.clear(host, roomDraftKey);
      await Promise.all([
        Storage.removeItem('maka.room.read.' + membershipId),
        Storage.removeItem(roomDraftKey),
      ]);
    } catch (reason) {
      if (leaving()) error.set(reasonText(reason));
      else toast.show({ tone: 'danger', message: reasonText(reason) });
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const leaveAction = (room: JoinedRoom) => (
    <RoomMenuItem label={tr('Leave room')} danger select={() => askLeave(room)} />
  );

  const sharedRooms = computed(() => [...joined().values()]);

  const roomActions = (session: AgentSession, extra?: JSX.Element) => (
    <>
      {extra}
      <RoomMenuItem
        label={tr('Rename room')}
        select={() => {
          options.closeNavigation();
          error.set('');
          renameTitle.set(session.title);
          renaming.set(session);
        }}
      />
      <RoomMenuItem
        label={session.pinned ? tr('Unpin room') : tr('Pin room')}
        select={() => {
          options.closeNavigation();
          void togglePinRoom(session);
        }}
      />
      <MenuSeparator style={menuSeparatorStyle()} />
      <RoomMenuItem
        label={session.archived ? tr('Restore room') : tr('Archive room')}
        select={() => {
          options.closeNavigation();
          void changeRoomArchive(session);
        }}
      />
      <RoomMenuItem
        label={tr('Delete room')}
        danger
        select={() => {
          options.closeNavigation();
          error.set('');
          removing.set(session);
        }}
      />
    </>
  );

  const rowMenu = (room: RoomRow) => {
    const common = (
      <>
        <RoomMenuItem
          label={tr('Room info')}
          select={() => {
            options.closeNavigation();
            info.set(room);
          }}
        />
        <RoomMenuItem
          label={tr('Copy room reference')}
          select={() => {
            void writeClipboardText(formatInlineMention(roomId(room), room.title, 'room')).then(
              () => toast.show({ message: tr('Copied') }),
              reportClipboardError,
            );
          }}
        />
      </>
    );
    if ('membershipId' in room)
      return (
        <>
          {common}
          <MenuSeparator style={menuSeparatorStyle()} />
          {leaveAction(room)}
        </>
      );
    return roomActions(
      room,
      <>
        <If when={room.hasUnread}>
          <RoomMenuItem
            label={tr('Mark as read')}
            select={() => void markRead(room).catch(report)}
          />
        </If>
        <RoomMenuItem
          label={room.muted ? tr('Unmute notifications') : tr('Mute notifications')}
          select={() => {
            options.closeNavigation();
            void markMuted(room, !room.muted).catch(report);
          }}
        />
        {common}
      </>,
    );
  };

  const roomRow = (room: () => RoomRow, shown: () => boolean, pressing: (id: string) => void) => {
    const clipped = signal(false);
    const active = () => currentRoomId() === roomId(room());
    const waiting = () => room().activity === 'waiting';
    const unread = () => {
      const item = room();
      return 'hasUnread' in item && item.hasUnread && !active();
    };
    const label = () => {
      const item = room();
      const title =
        'hostName' in item
          ? tr('{title} on {computer}', {
              title: item.title,
              computer: item.hostName,
            })
          : item.title;
      return waiting() ? `${title} · ${tr('Waiting for you')}` : title;
    };
    const working = () => room().activity === 'working';
    const pinned = () => {
      const item = room();
      return 'pinned' in item && item.pinned;
    };
    const unreadCount = () => {
      const item = room();
      return 'unreadCount' in item ? (item.unreadCount ?? 0) : 0;
    };
    const muted = () => {
      const item = room();
      return 'muted' in item && item.muted === true;
    };
    return (
      <ContextMenu
        offset={4}
        margin={8}
        popupStyle={floatingStyle()}
        trigger={
          <View
            role="button"
            focusable
            accessibilityLabel={unread() ? tr('{title}, unread', { title: label() }) : label()}
            accessibilityState={{ selected: active(), current: active() ? 'page' : undefined }}
            tooltip={textTooltip(
              () => (clipped() || label() !== room().title ? label() : undefined),
              'right',
            )}
            onMouseEnter={() => schedulePrefetchRoom(roomId(room()))}
            onMouseLeave={cancelHoverPrefetch}
            onPressDown={() => prefetchRoomNow(roomId(room()))}
            onPress={({ modifiers }) => {
              const id = roomId(room());
              if (modifiers.alt && options.openBeside && !active()) options.openBeside(id);
              else {
                pressing(id);
                options.openRoom(id);
              }
            }}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              height: sidebarRowHeight(),
              borderRadius: radius(CONTROL_RADIUS),
              ...(active() ? sidebarSelectedRowStyle() : { backgroundColor: 'transparent' }),
            }}
            hoverStyle={{
              backgroundColor: active()
                ? platform.idiom === 'terminal'
                  ? C.raised
                  : sidebarSelectedUsesSheet()
                    ? layered(C.sheet, 'hover')
                    : stateLayer('selected')
                : stateLayer('quiet'),
            }}
            activeStyle={{
              backgroundColor:
                active() && sidebarSelectedUsesSheet()
                  ? layered(C.sheet, 'press')
                  : stateLayer('press'),
            }}
            focusStyle={quietFocusStyle()}
          >
            <SidebarRoomTile
              agents={() => {
                const item = room();
                return 'membershipId' in item ? null : (item.roomAgents ?? 0);
              }}
              color={() => identityColor(roomColors(), roomId(room()), active())}
              unread={unread}
              selected={active}
              working={working}
              visible={shown}
            />
            <Text
              onTextLayout={({ lines }) =>
                clipped.set(lines.length > 1 || lines[0]?.text.trimEnd() !== room().title.trimEnd())
              }
              style={{
                ...sidebarLabelStyle,
                flex: 1,
                minWidth: 0,
                ...singleLineText,
                color: C.text,
                fontWeight:
                  unread() || waiting()
                    ? fontWeights.semibold
                    : active()
                      ? fontWeights.medium
                      : fontWeights.regular,
              }}
            >
              {room().title}
            </Text>
            <If when={pinned()}>
              <Icon name="pin" size={12} color={C.muted} />
            </If>
            <If when={muted()}>
              <Icon name="mute" size={12} color={C.muted} />
            </If>
            <View style={{ minWidth: SIDEBAR_STATUS_SLOT, alignItems: 'center' }}>
              <If
                when={waiting()}
                else={
                  <If when={unread()}>
                    <If
                      when={!muted() && unreadCount() > 0}
                      else={
                        <View
                          style={{
                            width: 8,
                            height: 8,
                            borderRadius: 4,
                            backgroundColor: muted() ? C.danger : C.accent,
                          }}
                        />
                      }
                    >
                      <View
                        style={{
                          minWidth: 16,
                          height: 16,
                          paddingHorizontal: 4,
                          borderRadius: 8,
                          backgroundColor: C.accent,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Text
                          style={{
                            ...captionTextStyle,
                            fontSize: 10,
                            lineHeight: 12,
                            color: C.onAccent,
                            fontVariant: ['tabular-nums'],
                          }}
                        >
                          {unreadCount() > 99 ? '99+' : String(unreadCount())}
                        </Text>
                      </View>
                    </If>
                  </If>
                }
              >
                <SidebarStatusMark kind={() => 'blocked'} />
              </If>
            </View>
          </View>
        }
      >
        <If when={!active() && Boolean(options.openBeside)}>
          <RoomMenuItem
            label={tr('Open beside')}
            hint={tr('{key}Click', {
              key: platform.os === 'macos' || platform.os === 'ios' ? '⌥' : 'Alt+',
            })}
            select={() => options.openBeside!(roomId(room()))}
          />
          <MenuSeparator style={menuSeparatorStyle()} />
        </If>
        {rowMenu(room())}
      </ContextMenu>
    );
  };

  /** Rooms shared by others sit in the same list; a globe in the tile tells them. */
  const roomRows = computed<RoomRow[]>(() => [...browser.sessions(), ...sharedRooms()]);
  const roomColors = computed((known?: IdentityColors) =>
    assignIdentityColors(roomRows().map(roomId), known),
  );
  const roomsHeight = () =>
    (roomRows().length + (browser.hasMore() ? 1 : 0) + (showRoomsLoading() ? 1 : 0)) *
    sidebarRowHeight();
  const roomList = (shown: () => boolean, pressing: (id: string) => void) => (
    <>
      <Each of={roomRows()} key={roomId}>
        {(room) => roomRow(room, shown, pressing)}
      </Each>
      <If when={browser.hasMore()}>
        <SidebarFoldRow
          label={tr('Show more')}
          open={false}
          foldable={false}
          toggle={() => void browser.loadMore()}
        />
      </If>
      <If when={showRoomsLoading()}>
        <View style={{ height: sidebarRowHeight(), justifyContent: 'center' }}>
          <LoadingIndicator />
        </View>
      </If>
    </>
  );

  const browserErrorHeight = signal(88);
  const joinedErrorHeight = signal(88);
  const noticesHeight = () =>
    (!appUpdater.isInstalling() && Boolean(browser.error()) ? browserErrorHeight() : 0) +
    (Boolean(joinedError()) ? joinedErrorHeight() : 0);
  const navigationContentHeight = () => {
    if (!expanded()) return 0;
    const rooms = roomsHeight();
    const window = sidebarRowHeight() * ROOM_ROWS;
    return noticesHeight() + (rooms <= window + sidebarRowHeight() ? rooms : window);
  };

  const navigationView = (layout?: {
    visible?: () => boolean;
    contentHeight?: () => number | undefined;
    contentStyle?: () => Record<string, unknown> | undefined;
    scrollbarInset?: () => { left?: number; right?: number } | undefined;
    listMarginEnd?: number;
  }) => {
    const shown = () => layout?.visible?.() ?? true;
    let pressedId: string | null = null;
    const list = () => (
      <>
        <If when={!appUpdater.isInstalling() && Boolean(browser.error())}>
          <View
            onLayout={({ bounds }) => {
              const measured = Math.ceil(bounds.size.height);
              if (measured > 0 && measured !== browserErrorHeight())
                browserErrorHeight.set(measured);
            }}
          >
            <InlineCallout
              surface="chrome"
              tone="danger"
              message={browser.error()}
              action={{
                label: tr('Retry'),
                onPress: () => void browser.refresh(),
              }}
            />
          </View>
        </If>
        <If when={Boolean(joinedError())}>
          <View
            onLayout={({ bounds }) => {
              const measured = Math.ceil(bounds.size.height);
              if (measured > 0 && measured !== joinedErrorHeight()) joinedErrorHeight.set(measured);
            }}
          >
            <InlineCallout
              surface="chrome"
              tone="danger"
              message={joinedError()}
              action={{ label: tr('Retry'), onPress: loadJoined }}
            />
          </View>
        </If>
        {roomList(shown, (id) => {
          pressedId = id;
        })}
      </>
    );
    const listHeight = () => {
      const limit = layout?.contentHeight?.();
      return limit === undefined ? undefined : Math.min(navigationContentHeight(), limit);
    };
    const offset = signal(0);
    const inView = (index: number) => {
      const height = listHeight();
      if (!expanded()) return false;
      if (height === undefined) return true;
      const row = sidebarRowHeight();
      const top = noticesHeight() + index * row - offset();
      return top + row * 0.25 >= 0 && top + row * 0.75 <= height;
    };
    const hiddenMark = computed<'blocked' | 'unread' | null>(() => {
      let mark: 'unread' | null = null;
      for (const [index, room] of roomRows().entries()) {
        const waiting = room.activity === 'waiting';
        const unread =
          'hasUnread' in room && room.hasUnread === true && roomId(room) !== currentRoomId();
        if ((!waiting && !unread) || inView(index)) continue;
        if (waiting) return 'blocked';
        mark = 'unread';
      }
      return mark;
    });
    let scroll: ScrollRef | undefined;
    const listedRoomId = computed(() => {
      const id = currentRoomId();
      return roomRows().some((room) => roomId(room) === id) ? id : null;
    });
    // A room opened from elsewhere comes into sight; one pressed here stays under the pointer.
    effect(() => {
      const id = listedRoomId();
      const pressed = pressedId === id;
      pressedId = null;
      if (pressed) return;
      untracked(() => {
        const height = listHeight();
        const index = roomRows().findIndex((room) => roomId(room) === id);
        if (index < 0 || height === undefined || inView(index)) return;
        const middle = noticesHeight() + (index + 0.5) * sidebarRowHeight();
        const end = Math.max(0, noticesHeight() + roomsHeight() - height);
        const y = Math.min(end, Math.max(0, middle - height / 2));
        if (scroll) scroll.scrollTo({ y, animated: !reduceMotion() });
        else offset.set(y);
      });
    });
    return (
      <HostProvider value={host}>
        <View
          testID="sidebar-rooms-section"
          style={{
            flexShrink: 0,
            minHeight: 0,
            // The rows never slide over the section below. The clip reaches past the scrollbar,
            // which sits outside the column.
            overflow: 'hidden',
            marginEnd: layout?.listMarginEnd ?? 0,
            paddingEnd: -(layout?.listMarginEnd ?? 0),
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              height: sidebarRowHeight(),
              gap: 2,
            }}
          >
            <Button
              accessibilityLabel={tr('Rooms')}
              expanded={expanded()}
              onPress={() => {
                animateDisclosure();
                expanded.set(!expanded());
              }}
              style={{
                flex: 1,
                minWidth: 0,
                height: sidebarRowHeight(),
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 8,
                gap: 6,
                borderRadius: radius(CONTROL_RADIUS),
              }}
              surface="subtle"
              focusStyle={quietFocusStyle()}
            >
              <Text
                role="header"
                style={{ ...sectionHeaderTextStyle(), ...singleLineText, flexShrink: 1 }}
              >
                {tr('Rooms')}
              </Text>
              <SidebarSectionChevron open={expanded()} />
              <If when={hiddenMark()}>
                {(kind) => (
                  <SidebarStatusMark testID="sidebar-rooms-hidden-mark" kind={kind} size={14} />
                )}
              </If>
            </Button>
            <Menu
              align="end"
              offset={4}
              {...dropdownMotionProps('bottom', 'end')}
              popupStyle={floatingStyle()}
              trigger={
                <Button
                  pressScale="icon"
                  accessibilityLabel={tr('Create or join a room')}
                  tooltip={textTooltip(() => tr('Create or join a room'))}
                  style={{
                    width: isTouchIdiom() ? sidebarRowHeight() : 26,
                    height: isTouchIdiom() ? sidebarRowHeight() : 26,
                    borderRadius: radius(CONTROL_RADIUS),
                    alignItems: 'center',
                    justifyContent: 'center',
                    flexShrink: 0,
                  }}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="plus" size={14} color={C.muted} />
                </Button>
              }
            >
              <RoomMenuItem label={tr('New room')} select={newRoom} />
              <RoomMenuItem
                label={tr('Join room')}
                select={() => {
                  options.closeNavigation();
                  openRoomJoin();
                }}
              />
            </Menu>
          </View>
          <If when={expanded()}>
            <If when={listHeight() !== undefined} else={list()}>
              <Scroll
                ref={(node) => {
                  scroll = node;
                  // NSH does not clear a ref when its element unmounts.
                  cleanup(() => {
                    scroll = undefined;
                  });
                }}
                contentOffset={{ y: untracked(offset) }}
                onScroll={(event) => offset.set(event.offset.y)}
                style={{
                  height: listHeight()!,
                  minHeight: 0,
                  marginEnd: layout?.listMarginEnd ?? 0,
                }}
                contentStyle={layout?.contentStyle?.()}
                scrollbarInset={layout?.scrollbarInset?.()}
                fadingEdgeLength={18}
              >
                {list()}
              </Scroll>
            </If>
          </If>
        </View>
      </HostProvider>
    );
  };

  const roomTitleFor = (id: string) =>
    joined().get(id)?.title ?? known().get(id)?.title ?? knownMeta().get(id)?.title ?? tr('Rooms');
  const mountedSlots = computed(() => {
    const guestMap = joined();
    return hotPool().mounted.map((id) => {
      const guest = guestMap.get(id);
      return { id, guest, mountKey: guest?.membershipId ?? id };
    });
  });
  const hasRooms = () => browser.sessions().length > 0 || joined().size > 0;
  const roomListLoading = () => browser.loading() || joinedLoading();
  const roomListError = () => browser.error() || joinedError();

  const content = () => (
    <HostProvider value={host}>
      <View style={{ flex: 1, minHeight: 0 }}>
        <If when={selected() === null}>
          <Header title={title()} browser={options.browser()} commands={() => {}} />
          <If
            when={roomListLoading() || Boolean(roomListError())}
            else={
              <EmptyStateCard
                icon="rooms"
                title={tr(hasRooms() ? 'Select a room' : 'No rooms yet')}
                detail={
                  hasRooms()
                    ? undefined
                    : tr(
                        'Create a room to collaborate with people and agents, or join an existing room.',
                      )
                }
              >
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'center',
                    flexWrap: 'wrap',
                    gap: 8,
                  }}
                >
                  <ActionButton
                    label={tr('New room')}
                    icon="plus"
                    tone="primary"
                    onPress={newRoom}
                  />
                  <ActionButton
                    label={tr('Join room')}
                    onPress={() => {
                      options.closeNavigation();
                      openRoomJoin();
                    }}
                  />
                </View>
              </EmptyStateCard>
            }
          >
            <If
              when={Boolean(roomListError())}
              else={
                <View style={{ padding: 24, alignItems: 'center' }}>
                  <LoadingIndicator label={tr('Loading…')} color={C.muted} />
                </View>
              }
            >
              <RegionEmptyError
                tone="danger"
                icon="rooms"
                title={roomListError()}
                retry={() => {
                  void browser.refresh();
                  loadJoined();
                }}
                retryLabel={tr('Retry')}
                style={{ paddingVertical: 48 }}
              />
            </If>
          </If>
        </If>
        <View
          style={{
            position: 'relative',
            flex: selected() !== null ? 1 : 0,
            minHeight: 0,
            display: selected() !== null ? 'flex' : 'none',
            flexDirection: 'column',
          }}
        >
          <Each of={mountedSlots()} key={(entry) => entry.mountKey}>
            {(entry) => {
              const { id: roomKey, guest } = entry();
              let attachedHandle: RoomComposerHandle | null = null;
              let attachedFind: (() => boolean) | null = null;
              const slot = () => sessionSlotPresentation(revealState(), roomKey);
              const roomVisible = () => shown() && selected() === roomKey;
              return (
                <View
                  style={
                    slot() === 'visible'
                      ? {
                          flex: 1,
                          minHeight: 0,
                          display: 'flex',
                          flexDirection: 'column',
                        }
                      : slot() === 'staging'
                        ? {
                            position: 'absolute',
                            top: 0,
                            right: 0,
                            bottom: 0,
                            left: 0,
                            display: 'flex',
                            flexDirection: 'column',
                            opacity: 0,
                            pointerEvents: 'none',
                          }
                        : { display: 'none' }
                  }
                >
                  <RoomTimeline
                    deploymentRevision={options.deploymentRevision}
                    sessionId={roomKey}
                    guest={guest}
                    guestLocalSessionId={
                      guest ? () => joined().get(roomKey)?.localSessionId ?? undefined : undefined
                    }
                    onGuestUnavailable={guest ? loadJoined : undefined}
                    localOwner={local && !guest}
                    host={host}
                    visible={roomVisible}
                    foreground={options.foreground}
                    title={() => roomTitleFor(roomKey)}
                    browser={options.browser}
                    inspecting={options.inspecting}
                    workspacePath={() =>
                      known().get(roomKey)?.workspace.path ??
                      knownMeta().get(roomKey)?.workspacePath ??
                      undefined
                    }
                    activeStageContext={guest ? undefined : options.activeStageContext}
                    directory={guest ? undefined : options.directory}
                    historyCache={historyCache}
                    onVisualReady={markRoomVisualReady}
                    roomMenuItems={(extra) =>
                      guest ? (
                        <>
                          {extra}
                          {leaveAction(guest)}
                        </>
                      ) : known().has(roomKey) ? (
                        roomActions(known().get(roomKey)!, extra)
                      ) : (
                        extra
                      )
                    }
                    name={name}
                    resolveNames={resolveNames}
                    rememberParticipants={rememberParticipants}
                    searchSessions={searchSessions}
                    openAgent={options.openAgent}
                    toggleAgent={options.toggleAgent}
                    openLink={(target, restoreFocus) =>
                      options.openLink(roomKey, target, restoreFocus)
                    }
                    openAttachment={guest ? undefined : options.openAttachment}
                    attach={(handle) => {
                      if (handle) {
                        attachedHandle = handle;
                        composers.set(roomKey, handle);
                      } else if (
                        attachedHandle !== null &&
                        composers.get(roomKey) === attachedHandle
                      ) {
                        attachedHandle = null;
                        composers.delete(roomKey);
                      }
                    }}
                    attachFind={(handler) => {
                      attachedFind = handler;
                      findHandlers.set(roomKey, handler);
                      return () => {
                        if (attachedFind === handler && findHandlers.get(roomKey) === handler) {
                          attachedFind = null;
                          findHandlers.delete(roomKey);
                        }
                      };
                    }}
                  />
                </View>
              );
            }}
          </Each>
        </View>
      </View>
    </HostProvider>
  );

  const overlays = () => (
    <HostProvider value={host}>
      <If when={info()}>
        <RoomInfo host={host} room={info()!} close={() => info.set(null)} />
      </If>
      <ModalDialog
        open={creating() && !choosingWorkspace()}
        size="form"
        onOpen={() => createInput?.focus()}
        onCancel={closeCreate}
      >
        <DialogHeader title={tr('New room')} />
        <View style={{ gap: 10 }}>
          <Input
            accessibilityLabel={tr('Room name')}
            placeholder={tr('Room name')}
            ref={(node) => {
              createInput = node;
            }}
            value={createTitle()}
            disabled={createBusy() || createSaving()}
            onChange={({ value }) => {
              if (createBusy() || createSaving()) return;
              createTitle.set(value);
              createDirty.set(true);
            }}
            onSubmit={() => void submitCreate()}
            style={{
              ...inputTextStyle,
              color: C.text,
              backgroundColor: C.raised,
              borderWidth: lineWidth(),
              borderColor: C.line,
              borderRadius: inputBorderRadius(),
              padding: 10,
            }}
            focusStyle={{ borderColor: C.accent }}
          />
          <Input
            accessibilityLabel={tr('Room topic')}
            placeholder={tr('Room topic (optional)')}
            value={createTopic()}
            disabled={createBusy() || createSaving()}
            onChange={({ value }) => {
              if (createBusy() || createSaving()) return;
              createTopic.set(value);
              createDirty.set(true);
            }}
            onSubmit={() => void submitCreate()}
            style={{
              ...captionTextStyle,
              color: C.text,
              backgroundColor: C.raised,
              borderWidth: lineWidth(),
              borderColor: C.line,
              borderRadius: inputBorderRadius(),
              padding: 10,
            }}
            focusStyle={{ borderColor: C.accent }}
          />
          <View style={{ gap: 4 }}>
            <Text
              style={{
                ...captionTextStyle,
                color: C.secondary,
                fontWeight: fontWeights.medium,
              }}
            >
              {tr('Workspace')}
            </Text>
            <Button
              accessibilityLabel={tr(createWorkspace() ? 'Change workspace' : 'Choose workspace')}
              disabled={createBusy() || createSaving()}
              onPress={() => {
                if (createBusy() || createSaving()) return;
                choosingWorkspace.set(true);
              }}
              style={{
                width: '100%',
                minHeight: 42,
                paddingHorizontal: 10,
                paddingVertical: 9,
                borderRadius: inputBorderRadius(),
                borderWidth: lineWidth(),
                borderColor: createWorkspace() ? C.line : C.lineSoft,
                backgroundColor: C.raised,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
              hoverStyle={{ borderColor: C.accent }}
              activeStyle={{ backgroundColor: stateLayer('press') }}
              focusStyle={{ borderColor: C.accent }}
            >
              <Icon name="folder" size={16} color={C.secondary} />
              <Text
                style={[
                  {
                    ...bodyTextStyle,
                    color: createWorkspace() ? C.text : C.muted,
                    flex: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {createWorkspaceLabel() || tr('Choose workspace')}
              </Text>
              <Text style={{ ...captionTextStyle, color: C.accentText }}>
                {createWorkspace() ? tr('Change workspace') : tr('Choose workspace')}
              </Text>
            </Button>
          </View>
          <If when={installedRoomSpaces().length > 0}>
            <CreateRoomSpaceSelector
              installed={installedRoomSpaces}
              selected={createSpace}
              includeChat={createIncludeChat}
              disabled={createBusy() || createSaving()}
              onSelect={(option) => {
                if (createBusy() || createSaving()) return;
                createSpace.set(option);
                createDirty.set(true);
                if (option) {
                  createIncludeChat.set(
                    option.defaultCompanionSpaces.length === 0 ||
                      option.defaultCompanionSpaces.includes(CHAT_PACKAGE),
                  );
                }
              }}
              onIncludeChatChange={(next) => {
                if (createBusy() || createSaving()) return;
                createIncludeChat.set(next);
                createDirty.set(true);
              }}
            />
          </If>
        </View>
        <If when={error()}>
          <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
        </If>
        <DialogFooter>
          <ActionButton
            label={tr('Cancel')}
            tone="quiet"
            onPress={closeCreate}
            disabled={createBusy() || createSaving()}
          />
          <ActionButton
            label={tr('New room')}
            tone="primary"
            onPress={() => void submitCreate()}
            disabled={createBusy() || createSaving() || !createTitle().trim()}
          />
        </DialogFooter>
      </ModalDialog>

      <If when={creating() && choosingWorkspace()}>
        <WorkspacePicker
          instance={1}
          current={() => creating() && choosingWorkspace()}
          close={() => {
            choosingWorkspace.set(false);
            return true;
          }}
          create={async (workspace) => {
            createWorkspace.set(workspace);
            createWorkspaceChanged.set(true);
            createDirty.set(true);
            if ('path' in workspace && typeof workspace.path === 'string') {
              createWorkspaceLabel.set(workspaceTailName(workspace.path));
            }
            choosingWorkspace.set(false);
            if (createTitle().trim()) await create(workspace);
          }}
        />
      </If>

      <ModalDialog
        open={Boolean(renaming())}
        size="form"
        onOpen={() => renameInput?.focus()}
        onCancel={() => {
          if (!createBusy()) renaming.set(null);
        }}
      >
        <DialogHeader title={tr('Rename room')} />
        <Input
          accessibilityLabel={tr('Room name')}
          ref={(node) => {
            renameInput = node;
          }}
          value={renameTitle()}
          onChange={({ value }) => renameTitle.set(value)}
          onSubmit={() => void rename()}
          style={{
            ...inputTextStyle,
            color: C.text,
            backgroundColor: C.raised,
            borderWidth: lineWidth(),
            borderColor: C.line,
            borderRadius: inputBorderRadius(),
            padding: 10,
          }}
          focusStyle={{ borderColor: C.accent }}
        />
        <If when={error()}>
          <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
        </If>
        <DialogFooter>
          <ActionButton
            label={tr('Cancel')}
            tone="quiet"
            onPress={() => renaming.set(null)}
            disabled={createBusy()}
          />
          <ActionButton
            label={tr('Save')}
            tone="primary"
            onPress={() => void rename()}
            disabled={createBusy() || !renameTitle().trim()}
          />
        </DialogFooter>
      </ModalDialog>

      <If when={leaving()}>
        <ModalDialog
          size="alert"
          role="alertdialog"
          accessibilityLabel={tr('Leave room')}
          onCancel={() => {
            if (!createBusy()) leaving.set(null);
          }}
        >
          <DialogHeader title={tr('Leave “{title}”?', { title: leaving()!.title })} wrapTitle />
          <If when={leaving()?.canArchiveAgent}>
            <Checkbox
              accessibilityLabel={tr('Also archive this agent')}
              checked={archive()}
              disabled={createBusy()}
              indicator={
                <ChoiceIndicator kind="checkbox" checked={archive()} disabled={createBusy()} />
              }
              onChange={() => archive.set(!archive())}
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}
            >
              <Text style={{ ...bodyTextStyle, flex: 1, color: C.text }}>
                {tr('Also archive this agent')}
              </Text>
            </Checkbox>
          </If>
          <If when={error()}>
            <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
          </If>
          <DialogFooter>
            <ActionButton
              label={tr('Cancel')}
              tone="quiet"
              autoFocus
              onPress={() => leaving.set(null)}
              disabled={createBusy()}
            />
            <ActionButton
              label={tr('Leave room')}
              tone="danger"
              onPress={() => void leave()}
              disabled={createBusy()}
            />
          </DialogFooter>
        </ModalDialog>
      </If>

      <If when={removing()}>
        <RoomRemovalDialog
          sessionId={removing()!.id}
          title={removing()!.title}
          busy={createBusy()}
          error={error()}
          onCancel={() => removing.set(null)}
          onConfirm={(removal) => void remove(removal)}
        />
      </If>
    </HostProvider>
  );

  const loadingRoomIds = new Set<string>();
  effect(() => {
    const id = selected();
    if (!id || qualifiedRoomSession(id) || untracked(known).has(id) || loadingRoomIds.has(id))
      return;
    loadingRoomIds.add(id);
    void host
      .query('agent', 'observe', { sessionId: id })
      .then(({ session }) => {
        if (alive && untracked(selected) === id) remember([session]);
      })
      .catch((reason) => {
        if (alive) error.set(reasonText(reason));
      })
      .finally(() => {
        loadingRoomIds.delete(id);
      });
  });

  return {
    title,
    open,
    viewing: (sessionId: string) =>
      shown() && options.foreground() && currentRoomId() === sessionId,
    evictRoom: evictMountedRoom,
    navigation: navigationView,
    navigationExpanded: () => expanded(),
    navigationContentHeight,
    overlays,
    content,
    flush: () => activeComposer()?.flush() ?? Promise.resolve(),
    flushBackground: () => activeComposer()?.flushBackground(),
    flushForLeave: () => activeComposer()?.flushForLeave() ?? Promise.resolve(),
    deliverPrompt: (action: RoomComposerPromptAction) =>
      activeComposer()?.deliverPrompt(action) ?? false,
    openFind: () => {
      const id = currentRoomId();
      return id ? (findHandlers.get(id)?.() ?? false) : false;
    },
    directory: () =>
      selected()
        ? (known().get(selected()!)?.workspace.path ??
          knownMeta().get(selected()!)?.workspacePath ??
          undefined)
        : undefined,
    report,
  };
}

/** Apply or revert a single human reaction on a specific message without touching other rows. */
function applyHumanReaction(
  list: readonly AgentRoomMessage[],
  messageId: string,
  emoji: string,
  wantAdd: boolean,
): AgentRoomMessage[] {
  return list.map((msg) => {
    if (msg.id !== messageId) return msg;
    const current = msg.reactions ?? [];
    const idx = current.findIndex((r) => r.emoji === emoji);
    if (wantAdd) {
      if (idx < 0) {
        return { ...msg, reactions: [...current, { emoji, actors: [{ kind: 'human' as const }] }] };
      }
      const entry = current[idx]!;
      if (entry.actors.some((a) => a.kind === 'human')) return msg;
      return {
        ...msg,
        reactions: current.map((r, i) =>
          i === idx ? { ...r, actors: [...r.actors, { kind: 'human' as const }] } : r,
        ),
      };
    }
    if (idx < 0) return msg;
    const entry = current[idx]!;
    if (!entry.actors.some((a) => a.kind === 'human')) return msg;
    const remaining = entry.actors.filter((a) => a.kind !== 'human');
    const reactions =
      remaining.length === 0
        ? current.filter((_, i) => i !== idx)
        : current.map((r, i) => (i === idx ? { ...r, actors: remaining } : r));
    return { ...msg, reactions };
  });
}

type RoomBoundary = { kind: 'message'; id: string } | { kind: 'start' };
type RoomVisit =
  | { phase: 'away' }
  | { phase: 'capturing' }
  | { phase: 'placing'; readSeq: number; target: string }
  | { phase: 'reading'; readSeq: number | null };

export function RoomTimeline(props: {
  deploymentRevision?: () => number | undefined;
  guest?: JoinedRoom;
  guestLocalSessionId?(): string | undefined;
  onGuestUnavailable?(): void;
  localOwner?: boolean;
  directory?: RoomDirectory;
  sessionId: string;
  host: Host;
  visible(): boolean;
  foreground(): boolean;
  title?(): string;
  browser?(): BrowserHeader;
  inspecting?(): string | null;
  roomMenuItems?(extra?: JSX.Element): JSX.Element;
  workspacePath?(): string | undefined;
  activeStageContext?(sessionId: string): StageActiveContext | null;
  historyCache?: SessionHistoryCache<AgentRoomHistoryPage>;
  onVisualReady?(sessionId: string): void;
  name(id: string): string;
  resolveNames(ids: string[]): Promise<void>;
  rememberParticipants?(items: readonly AgentRoomMember[]): void;
  searchSessions(query: string): Promise<AgentSession[]>;
  openAgent(id: string): void;
  toggleAgent?(id: string): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  openAttachment?(attachment: AttachmentFilePreview): void;
  attach(handle: RoomComposerHandle | null): void;
  attachFind?(handler: () => boolean): () => void;
}) {
  const guest = props.guest;
  const canManageSchedules = () => !guest && Boolean(props.localOwner);
  const scheduleEditor = signal<{ taskId: string | null } | null>(null);
  const schedulesDialog = signal(false);
  const own = (message: AgentRoomMessage) => isOwnRoomMessage(message, guest?.membershipId);
  const visitMessage = (message: AgentRoomMessage): RoomVisitMessage => ({
    id: message.id,
    sequence: message.sequence,
    own: own(message),
  });

  const guestOwnMemberId = guest ? `guest_agent_${guest.membershipId}` : null;
  const resolveLocalMemberSession = (id: string): string | null => {
    if (guest) return id === guestOwnMemberId ? (props.guestLocalSessionId?.() ?? null) : null;
    if (guestMember(id) || qualifiedRoomSession(id)) return null;
    return id;
  };
  const inspectedMemberId = (): string | null => {
    const current = props.inspecting?.() ?? null;
    if (!current) return null;
    if (guest) {
      const local = props.guestLocalSessionId?.();
      return local && current === local ? guestOwnMemberId : null;
    }
    return current;
  };
  const activateAgent = (id: string, toggle: boolean) => {
    const local = resolveLocalMemberSession(id);
    if (local) {
      if (toggle && props.toggleAgent) props.toggleAgent(local);
      else props.openAgent(local);
      return;
    }
    if (guest || guestMember(id)) {
      if (membersById().has(id)) composer?.mention(id);
      return;
    }
    const remote = qualifiedRoomSession(id);
    if (remote) void props.directory?.openAgent(remote.rootId, remote.sessionId);
  };
  const openAgent = (id: string) => activateAgent(id, false);
  const toggleAgent = (id: string) => activateAgent(id, true);
  const openLink = async (target: string, restoreFocus: () => boolean) => {
    const sessionId = qualifiedRoomSession(target) ? target : sessionIdFromLink(target);
    if (sessionId) openAgent(sessionId);
    else if (!guest) await props.openLink(target, restoreFocus);
    else if (/^https?:\/\//i.test(target)) await props.host.openBrowser(target);
  };

  const messages = signal<AgentRoomMessage[]>([]);
  const topic = signal('');
  const defaultResponder = signal<string | null>(null);
  const ownerDisplayName = signal<string | undefined>(undefined);
  const ownerAvatarId = signal<string | undefined>(undefined);
  const members = signal<AgentRoomMember[]>([]);
  const membersById = computed(() => new Map(members().map((m) => [roomMemberId(m), m])));
  const planSeats = signal<ReadonlyMap<string, string>>(new Map());
  const rememberPlanSeats = (list: readonly AgentRoomMember[]) => {
    const known = planSeats();
    const found = list.filter((member) => member.plan && !known.has(roomMemberId(member)));
    if (found.length === 0) return;
    planSeats.set(
      new Map([
        ...known,
        ...found.map((member) => [roomMemberId(member), roomSeatId(member)] as const),
      ]),
    );
  };
  const seatId = (id: string) => planSeats().get(id) ?? id;
  const seats = computed(() => new Map(members().map((m) => [roomSeatId(m), m])));
  const historicalParticipants = signal<Map<string, AgentRoomMember>>(new Map());
  const allMembersById = computed(() => {
    const merged = new Map(historicalParticipants());
    for (const member of members()) merged.set(roomMemberId(member), member);
    return merged;
  });
  const name = (id: string) => {
    const guestLabel = formatGuestMemberLabel(id, allMembersById(), {
      guest: tr('Guest'),
      guestAgent: tr('Guest agent'),
    });
    if (guestLabel) return guestLabel;
    if (!guest) {
      if (id === 'human') return ownerDisplayName() || tr('You');
      const local = seats().get(seatId(id));
      if (local) {
        const title = local.unavailable ? tr('Deleted session') : local.title;
        if (local.rootId) {
          return (
            title +
            ' · ' +
            (local.rootName || roomRootLabel(props.directory?.roots() ?? [], local.rootId))
          );
        }
        return title;
      }
      return props.name(id);
    }
    if (id === 'human') return roomOwnerLabel(membersById().get('human')?.title, guest.hostName);
    const member = membersById().get(id) ?? historicalParticipants().get(id);
    return (member?.title ?? tr('Deleted session')) + ' · ' + guest.hostName;
  };
  const pinnedMessages = signal<AgentRoomMessage[]>([]);
  const before = signal<string | null>(null);
  const after = signal<string | null>(null);
  const unseenCount = signal(0);
  const highlightedId = signal<string | null>(null);
  const highlightTick = signal(0);
  const reactionBursts = signal(new Map<string, number>());
  const ready = signal(false);
  const showTimelineLoading = delayed(() => !ready(), LOADING_DELAY_MS);
  const error = signal('');
  const connecting = signal(false);
  const streamBroken = signal(false);
  const initialSurface = computed(() =>
    resolveRoomTimelineInitialSurface({
      ready: ready(),
      showLoading: showTimelineLoading(),
      connecting: connecting(),
      error: error(),
      updatingApp: appUpdater.isInstalling(),
    }),
  );
  const initialError = computed(() => {
    const surface = initialSurface();
    return surface.kind === 'error' ? surface : null;
  });
  const guestLink = signal<RoomLink | null>(null);
  const loadingEarlier = signal(false);
  const loadingNewer = signal(false);
  const readingPositionKnown = isRoomReadingPositionKnown(props.sessionId);
  const peekedRestore = peekRoomReadingPosition(props.sessionId);
  const opensAwayFromTail = !readingPositionKnown || peekedRestore !== null;
  const atEnd = signal(!opensAwayFromTail);
  const throughSignal = signal(0);
  const viewer = signal<ImagePreview | null>(null);
  const activeBodySegmentMemo = createActiveSegmentMemo();
  const collectBodyImageEntries = () => {
    const items: BodyImageMessageInput[] = [];
    const seenMemoKeys = new Set<string>();
    for (const message of messages()) {
      if (message.deletedAt) continue;
      const ownerKey = `room:${message.id}`;
      seenMemoKeys.add(ownerKey);
      const markdownSegments = activeBodySegmentMemo.extract(ownerKey, message.content.text, {
        streaming: false,
        interactiveBlocks: true,
      });
      const attachments =
        !guest && message.content.attachments.length > 0
          ? message.content.attachments.map((attachment, index) => ({
              key: index,
              name: attachment.name,
              mimeType: attachment.mimeType,
              kind: attachment.kind,
              read: {
                sessionId: props.sessionId,
                offset: 0,
                source: {
                  kind: 'room' as const,
                  messageId: message.id,
                  attachmentIndex: index,
                },
              },
            }))
          : undefined;
      if (markdownSegments.length === 0 && (!attachments || attachments.length === 0)) continue;
      items.push({
        ownerKey,
        sessionId: props.sessionId,
        markdownSegments,
        attachments,
      });
    }
    activeBodySegmentMemo.prune(seenMemoKeys);
    return buildBodyImageDescriptors(items);
  };
  const bodyGallery = createBodyImageGallery({
    host: props.host,
    collectEntries: collectBodyImageEntries,
    canOpen: props.visible,
    onIdle: () => activeBodySegmentMemo.clear(),
  });
  effect(() => {
    if (!props.visible() && untracked(bodyGallery.viewing) !== null) {
      bodyGallery.close();
    }
  });
  const previewRoomImage = (image: ImagePreview) => {
    const acquired = image.resolveGallery?.();
    if (acquired) {
      const opened = bodyGallery.open(acquired.start, image.restoreFocus);
      acquired.release();
      if (opened) return;
    }
    viewer.set(image);
  };
  const membersOpen = signal(false);
  const inspectorOpen = signal(platform.idiom !== 'terminal' && windowSize().width >= 1100);
  const inspectorTab = signal<RoomInspectorTab>('members');
  const canDockInspector = () =>
    Boolean(props.browser) &&
    platform.idiom !== 'terminal' &&
    !isTouchIdiom() &&
    !props.inspecting?.() &&
    !props.browser?.().previewDocked &&
    windowSize().width >= 960;
  const showInspector = () => canDockInspector() && !pluginSpaceActive() && inspectorOpen();
  const schedulePanelVisible = () =>
    schedulesDialog() || (showInspector() && inspectorTab() === 'scheduled');
  const roomSchedules = useRoomSchedules(
    props.host,
    () => props.sessionId,
    () => canManageSchedules() && props.visible() && schedulePanelVisible(),
  );
  const roomScheduleCount = useRoomScheduleCount(
    props.host,
    () => props.sessionId,
    () => canManageSchedules() && props.visible(),
  );
  const editingTopic = signal(false);
  const topicDraft = signal('');
  const editingMessageId = signal<string | null>(null);
  const editDraft = signal('');
  const savingEdit = signal(false);
  // The human message the composer is sending, shown until history holds the posted one.
  // Matched by the loaded tail sequence at send time, not by clocks: a remote Host's clock
  // can differ from this machine's.
  const sending = signal<{ message: AgentRoomMessage; after: number } | null>(null);
  const postedSending = (message: AgentRoomMessage) => {
    const outgoing = sending();
    return (
      outgoing !== null &&
      own(message) &&
      message.sequence > outgoing.after &&
      message.content.text.trim() === outgoing.message.content.text.trim()
    );
  };
  const visibleSending = () => {
    const outgoing = sending();
    if (outgoing === null || after() !== null) return null;
    return messages().some(postedSending) ? null : outgoing.message;
  };
  const promptHistory = computed(() => {
    const texts: string[] = [];
    for (const message of messages()) {
      if (!message.deletedAt && own(message) && message.content.text.trim()) {
        texts.push(message.content.text);
      }
    }
    const outgoing = visibleSending();
    if (outgoing?.content.text.trim()) texts.push(outgoing.content.text);
    return dedupePromptHistory(texts);
  });

  const rise = createAnimatedValue(motionEnabled() ? 6 : 0);
  const fade = createAnimatedValue(motionEnabled() ? 0.92 : 1);
  if (motionEnabled()) {
    void rise.spring(0, ROOM_SPRING.roomSwitch);
    void fade.timing(1, { duration: durations.fast, easing: Easing.bezier(...easeOut) });
  }

  const liveAddedIds = new Set<string>();
  const watchState: RoomWatchState = { through: 0, revision: null };
  const runTimeline = createSerialQueue();
  let alive = true;
  let list: ListRef | null = null;
  let stream: { close(): Promise<void> } | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | undefined;
  let reconnectBackoff = 1000;
  let composer: RoomComposerHandle | null = null;
  const ROOM_CONTENT_PADDING_VERTICAL = 18;
  const ROOM_AT_END_THRESHOLD = 48;
  const ROOM_JUMP_TOP_OFFSET = 80;
  let pendingRestore: RoomReadingPosition | null = null;
  let degradedToTail = false;
  let initialScrollDone = false;
  const initialLoaded = signal(false);
  let visualReadySent = false;
  let scrollSaveTimer: ReturnType<typeof setTimeout> | undefined;
  let highlightClearTimer: ReturnType<typeof setTimeout> | undefined;
  type DeferredRoomWatch = { through: number; revision: number; seq: number };
  let watchArrivalSeq = 0;
  let pendingHiddenWatch: DeferredRoomWatch | null = null;
  let lastMeasuredPosition: RoomReadingPosition | null = null;
  let lastMarked: string | null = null;
  let viewportHeight = 0;
  let placingInFlight = false;
  const notifyVisualReady = () => {
    if (visualReadySent || !alive) return;
    visualReadySent = true;
    props.onVisualReady?.(props.sessionId);
  };
  const viewing = () => props.visible() && props.foreground();
  useLocalDayClock(() => props.visible() && lifecycle() !== 'background');

  const focused = signal(false);
  const batchExport = createMessageBatchExportController({
    focused,
    canSelect: props.visible,
    canHandleEscape: () =>
      !hasOpenModalSurface() &&
      !roomFind.open() &&
      !membersOpen() &&
      !editingTopic() &&
      !viewer() &&
      editingMessageId() === null,
    countSelected: (selectedIds) =>
      countSelectedExportables(
        messages(),
        selectedIds,
        (message) => message.id,
        (message) => isRoomMessageExportable(message),
      ),
    resolveMessages: (selectedIds) => {
      const chosen = selectOrderedExportables(
        messages(),
        selectedIds,
        (message) => message.id,
        (message) => isRoomMessageExportable(message),
      );
      if (chosen.length === 0) return null;
      const roomTitle = props.title?.();
      return chosen.map((message) =>
        exportMessageFromRoomMessage(message, {
          resolveSessionName: name,
          humanLabel: tr('You'),
          roomTitle,
        }),
      );
    },
    conversationTitle: props.title,
  });

  // The New line marks what was unread when this visit began. It is a snapshot: markRead moves
  // the Host's read position moments later, and the line must stay put. markRead and the
  // automatic scroll to the end wait while the visit is capturing or placing.
  const visit = signal<RoomVisit>({ phase: 'away' });
  let tickets = 0;
  let boundaryReady: Promise<void> | null = null;
  let pendingBoundary: { ticket: number; boundary: RoomBoundary | null } | null = null;
  const holdTail = () => visit().phase === 'capturing' || visit().phase === 'placing';
  // While the visit or a jump decides where the room opens, scroll reports describe a position
  // nobody chose: they must not move atEnd or become a saved reading position.
  const positionUnsettled = () => holdTail() || pendingScrollId !== null;
  // Layout skipped the scroll to the end while the visit held it; catch up when it reads.
  const readHere = (readSeq: number | null) => {
    visit.set({ phase: 'reading', readSeq });
    if (atEnd() && after() === null) list?.scrollToEnd({ animated: false });
  };
  const firstUnreadId = () => {
    const current = visit();
    if (current.phase !== 'placing' && current.phase !== 'reading') return null;
    const sequence = current.readSeq;
    if (sequence === null) return null;
    return messages().find((message) => message.sequence > sequence && !own(message))?.id ?? null;
  };

  const cancelRoomRestore = () => {
    pendingRestore = null;
    degradedToTail = false;
    initialScrollDone = true;
  };
  const cancelRoomScrollSave = () => {
    clearTimeout(scrollSaveTimer);
    scrollSaveTimer = undefined;
  };
  const persistRoomScrollPosition = async (): Promise<void> => {
    cancelRoomScrollSave();
    if (!initialLoaded() || !initialScrollDone || pendingRestore !== null || degradedToTail) return;
    if (positionUnsettled()) return;
    if (atEnd() && after() === null) {
      lastMeasuredPosition = null;
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    if (!list) return;
    const measured = await list.measureScrollPosition().catch(() => null);
    if (!alive || !measured || positionUnsettled()) return;
    if (atEnd() && after() === null) {
      lastMeasuredPosition = null;
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    const items = messages();
    if (items.length === 0) return;
    const clampedIndex = Math.max(0, Math.min(measured.index, items.length - 1));
    const anchor = items[clampedIndex];
    if (!anchor) return;
    const position: RoomReadingPosition = {
      kind: 'room',
      messageId: anchor.id,
      offset: Math.round(measured.offset * 100) / 100,
      nearTail: after() === null,
    };
    lastMeasuredPosition = position;
    saveSessionReadingPosition(props.sessionId, position);
  };
  const persistRoomScrollPositionSync = () => {
    cancelRoomScrollSave();
    if (!initialLoaded() || !initialScrollDone || pendingRestore !== null || degradedToTail) return;
    if (positionUnsettled()) return;
    if (atEnd() && after() === null) {
      lastMeasuredPosition = null;
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    if (lastMeasuredPosition) {
      saveSessionReadingPosition(props.sessionId, lastMeasuredPosition);
    }
  };
  const scheduleRoomScrollSave = () => {
    if (!initialLoaded() || !initialScrollDone || pendingRestore !== null || degradedToTail) return;
    if (positionUnsettled()) return;
    if (atEnd() && after() === null) {
      cancelRoomScrollSave();
      lastMeasuredPosition = null;
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    clearTimeout(scrollSaveTimer);
    scrollSaveTimer = setTimeout(() => {
      scrollSaveTimer = undefined;
      if (alive) void persistRoomScrollPosition();
    }, 150);
  };

  const map = computed(() => new Map(messages().map((message) => [message.id, message])));
  const rememberHistoricalParticipants = (
    list: readonly AgentRoomMember[] | undefined,
    replace = false,
  ) => {
    if (!list || list.length === 0) {
      if (replace && historicalParticipants().size > 0) historicalParticipants.set(new Map());
      return;
    }
    const current = historicalParticipants();
    let next: Map<string, AgentRoomMember> | null = replace ? new Map() : null;
    for (const member of list) {
      if (!member.unavailable) continue;
      const key = roomMemberId(member);
      if (next) {
        next.set(key, member);
        continue;
      }
      const prev = current.get(key);
      if (
        prev &&
        prev.title === member.title &&
        prev.ownerName === member.ownerName &&
        prev.avatarId === member.avatarId
      ) {
        continue;
      }
      next = new Map(current);
      next.set(key, member);
    }
    if (next) historicalParticipants.set(next);
  };
  const avatarId = (id: string): string | undefined => {
    if (id === 'human') {
      return ownerAvatarId() ?? membersById().get('human')?.avatarId ?? undefined;
    }
    return (seats().get(seatId(id)) ?? historicalParticipants().get(id))?.avatarId ?? undefined;
  };

  const waitingMembers = () =>
    members().filter(
      (m) =>
        !m.unavailable &&
        !m.archived &&
        (m.activity === 'waiting' || (m.pendingInteractions ?? 0) > 0),
    );

  const read = async (position: HistoryPosition): Promise<AgentRoomHistoryPage> => {
    const result = await props.host.query('agent', 'history', {
      sessionId: props.sessionId,
      position,
    });
    if (result.kind !== 'room') throw new Error('Expected Room history.');
    return result.page;
  };

  const roomLayout = signal<RoomLayout>(defaultChatLayout());
  const spacesOpen = signal(false);
  const chatDrawerOpen = signal(false);
  const localEscapedToChat = signal(false);
  const detailInstalledSpaces = signal<InstalledRoomSpaceOption[]>([]);
  const installedError = signal('');
  let installedRead = 0;

  const refreshDetailInstalledSpaces = async (): Promise<void> => {
    if (guest) return;
    const reading = ++installedRead;
    installedError.set('');
    try {
      const list = await loadInstalledRoomSpaces(props.host);
      if (alive && reading === installedRead) detailInstalledSpaces.set(list);
    } catch (reason) {
      if (alive && reading === installedRead) installedError.set(reasonText(reason));
    }
  };

  effect(() => {
    void props.deploymentRevision?.();
    void refreshDetailInstalledSpaces();
  });

  const openSpaces = () => {
    void refreshDetailInstalledSpaces();
    spacesOpen.set(true);
  };

  const applyRoomLayout = (raw: RoomLayout): void => {
    const next = normalizeRoomLayout(raw);
    const prevPrimary = untracked(roomLayout).primary;
    roomLayout.set(next);
    if (next.primary !== prevPrimary) {
      localEscapedToChat.set(false);
    }
  };

  const loadRoomLayout = async (): Promise<void> => {
    try {
      const core = await props.host.query('agent', 'roomCore', {
        sessionId: props.sessionId,
      });
      if (!alive) return;
      applyRoomLayout(core.layout);
    } catch {
      // Rooms without core layout fall back to built-in chat.
    }
  };

  const updateRoomLayout = async (next: RoomLayout): Promise<void> => {
    const res = roomResult<RoomManageOutput>(
      (
        await props.host.control('roomManage', {
          sessionId: props.sessionId,
          action: { kind: 'set_layout', layout: next },
        })
      ).reply,
    );
    if (!alive) return;
    if (res.kind === 'layout_updated') {
      roomLayout.set(normalizeRoomLayout(res.layout));
      localEscapedToChat.set(false);
    }
  };

  const activeSpaceBinding = computed(() => primarySpaceBinding(roomLayout()));
  const pluginSpaceId = computed(() => {
    const binding = activeSpaceBinding();
    return binding && binding.package !== CHAT_PACKAGE ? binding.id : null;
  });
  const escapedFromPlugin = () => localEscapedToChat() && pluginSpaceId() !== null;
  const pluginSpaceActive = () => !localEscapedToChat() && pluginSpaceId() !== null;
  const activeInstalledSpace = computed(() => {
    const binding = activeSpaceBinding();
    return detailInstalledSpaces().find(
      (item) => item.packageId === binding?.package && item.spaceId === binding.entry,
    );
  });
  const activePackageRevision = computed(() => {
    const config = activeSpaceBinding()?.config as { packageRevision?: string } | undefined;
    return config?.packageRevision ?? activeInstalledSpace()?.packageRevision;
  });
  const primarySpaceTitle = () => {
    const binding = activeSpaceBinding();
    if (!binding || binding.package === CHAT_PACKAGE) return tr('Chat');
    return activeInstalledSpace()?.displayName ?? binding.id;
  };
  const activeSpaceTitle = () => (escapedFromPlugin() ? tr('Chat') : primarySpaceTitle());
  const escapePluginSpace = () => {
    const layout = roomLayout();
    const chat = layout.spaces.find((s: { package: string }) => s.package === CHAT_PACKAGE);
    if (!guest && chat) {
      void updateRoomLayout(switchPrimarySpace(layout, chat.id)).catch(() => {
        if (alive && roomLayout().primary === layout.primary) localEscapedToChat.set(true);
      });
    } else {
      localEscapedToChat.set(true);
    }
  };

  const readState = () => props.host.query('agent', 'roomState', { sessionId: props.sessionId });
  const publishState = (
    state: Output<'agent', 'roomState'>,
    options?: { reloadLayout?: boolean },
  ) => {
    if (!alive) return;
    batch(() => {
      topic.set(state.topic);
      defaultResponder.set(state.defaultResponder ?? null);
      ownerDisplayName.set(state.ownerDisplayName ?? undefined);
      ownerAvatarId.set(state.ownerAvatarId ?? undefined);
      rememberPlanSeats(state.members);
      members.set(state.members);
      pinnedMessages.set(state.pinned);
      if (state.layout) applyRoomLayout(state.layout);
    });
    if (!state.layout && (options?.reloadLayout ?? true)) void loadRoomLayout();
    if (guest) return;
    props.rememberParticipants?.(state.members);
    const remote = state.members.filter((member) => member.rootId);
    if (remote.length) void props.resolveNames(remote.map(roomMemberId));
  };

  const loadState = async (options?: { reloadLayout?: boolean }) =>
    publishState(await readState(), options);

  const loadedSequence = () => messages().at(-1)?.sequence ?? 0;

  const publish = (
    page: AgentRoomHistoryPage,
    mode: 'replace' | 'append' | 'prepend',
    markLive = false,
    options?: { advanceWatchThrough?: boolean; updateAfter?: boolean },
  ) => {
    if (!alive) return;
    const advanceWatchThrough = options?.advanceWatchThrough ?? true;
    const updateAfter = options?.updateAfter ?? true;
    if (page.participants && page.participants.length > 0) {
      rememberPlanSeats(page.participants);
      rememberHistoricalParticipants(page.participants, mode === 'replace');
      if (!guest) props.rememberParticipants?.(page.participants);
    } else if (mode === 'replace') {
      rememberHistoricalParticipants(undefined, true);
    }
    if (markLive) {
      const existingIds = new Set(messages().map((m) => m.id));
      for (const item of page.items) {
        if (!existingIds.has(item.id) && !postedSending(item)) liveAddedIds.add(item.id);
      }
    }
    const merged = mode === 'replace' ? page.items : [...messages(), ...page.items];
    batch(() => {
      const next = [...new Map(merged.map((message) => [message.id, message])).values()].sort(
        (a, b) => a.sequence - b.sequence,
      );
      messages.set(next);
      if (mode !== 'append') before.set(page.before ?? null);
      if (mode !== 'prepend' && updateAfter) after.set(page.after ?? null);
      // Never advance watchState.through on prepend, incomplete middle pages, or SWR cache previews,
      // and never roll it backwards if a newer watch frame arrived while this read was in flight.
      const tailSeq = next.at(-1)?.sequence ?? 0;
      if (advanceWatchThrough) {
        if (mode === 'replace') {
          watchState.through = Math.max(watchState.through, page.through);
        } else if (mode === 'append' && page.after === null) {
          watchState.through = Math.max(watchState.through, tailSeq);
        }
      }
      throughSignal.set(Math.max(throughSignal(), page.through));
      if (after() === null && tailSeq >= watchState.through) unseenCount.set(0);
      ready.set(true);
    });
    if (pendingRestore) {
      tryApplyRestore();
    } else if (pendingScrollId) {
      scrollToMessage(pendingScrollId);
    }
    if (guest) return;
    const ids = page.items.flatMap((message) => [
      ...message.mentions,
      ...(roomAuthorSession(message) ? [roomAuthorSession(message)!] : []),
    ]);
    void props.resolveNames(ids).catch(() => {});
  };

  let pendingScrollId: string | null = null;

  const scrollToMessage = (messageId: string): boolean => {
    if (!list) return false;
    const index = messages().findIndex((message) => message.id === messageId);
    if (index < 0) return false;
    pendingScrollId = null;
    if (after() !== null) atEnd.set(false);
    list.scrollToIndex({
      index,
      viewPosition: 0,
      viewOffset: ROOM_JUMP_TOP_OFFSET,
      animated: !reduceMotion(),
    });
    return true;
  };

  const tryApplyRestore = (): boolean => {
    if (!pendingRestore || !list) return false;
    const index = messages().findIndex((message) => message.id === pendingRestore!.messageId);
    if (index < 0) return false;
    const offset = pendingRestore.offset;
    pendingRestore = null;
    initialScrollDone = true;
    list.scrollToIndex({
      index,
      viewPosition: 0,
      viewOffset: -offset,
      animated: false,
    });
    return true;
  };

  const tryPlace = () => {
    const current = visit();
    if (current.phase !== 'placing' || !list || viewportHeight <= 0 || placingInFlight) return;
    const index = messages().findIndex((message) => message.id === current.target);
    if (index < 0) {
      readHere(current.readSeq);
      return;
    }
    // Anchor at the live tail before measuring so shouldOpenRoomAtUnread evaluates against
    // the true bottom viewport (cold opens with opensAwayFromTail or post-SWR/prefetch growth).
    list.scrollToEnd({ animated: false });
    placingInFlight = true;
    void list
      .measureScrollPosition()
      .catch(() => null)
      .then((measured) => {
        placingInFlight = false;
        if (!alive || visit() !== current || !list) return;
        if (measured === null) return;
        if (shouldOpenRoomAtUnread(index, measured)) {
          atEnd.set(false);
          list.scrollToIndex({
            index,
            viewPosition: 0,
            viewOffset: ROOM_JUMP_TOP_OFFSET,
            animated: false,
          });
        } else {
          atEnd.set(true);
          list.scrollToEnd({ animated: false });
        }
        visit.set({ phase: 'reading', readSeq: current.readSeq });
      });
  };

  // The user scrolling takes over from the automatic placement.
  const stopPlacing = () => {
    const current = visit();
    if (current.phase === 'placing') visit.set({ phase: 'reading', readSeq: current.readSeq });
  };

  // Runs inside `runTimeline` once history is loaded; the initial load calls it after publishing.
  const settleVisitLocked = async () => {
    const pending = pendingBoundary;
    if (!pending || !initialLoaded() || !alive || pending.ticket !== tickets) return;
    pendingBoundary = null;
    const plan = resolveRoomVisit({
      boundary: pending.boundary,
      messages: messages().map(visitMessage),
      startLoaded: before() === null,
      mayPlace: pendingRestore === null && !degradedToTail && atEnd() && after() === null,
    });
    if (plan.kind === 'none') readHere(null);
    else if (plan.kind === 'line') readHere(plan.readSeq);
    else if (plan.kind === 'place') {
      visit.set({ phase: 'placing', readSeq: plan.readSeq, target: plan.target });
      tryPlace();
    } else if (pending.boundary?.kind === 'message') {
      const boundary = pending.boundary;
      try {
        const page = await read({ kind: 'around_message', messageId: boundary.id });
        if (!alive || pending.ticket !== tickets) return;
        const found = resolveRoomVisit({
          boundary,
          messages: page.items.map(visitMessage),
          startLoaded: false,
          mayPlace: true,
        });
        if (found.kind === 'place') {
          atEnd.set(false);
          pendingScrollId = found.target;
          publish(page, 'replace');
          visit.set({ phase: 'reading', readSeq: found.readSeq });
        } else {
          readHere(null);
        }
      } catch {
        if (alive && pending.ticket === tickets) readHere(null);
      }
    }
  };

  const beginVisit = () => {
    const ticket = ++tickets;
    pendingBoundary = null;
    visit.set({ phase: 'capturing' });
    const captured = (async () => {
      let boundary: RoomBoundary | null = null;
      try {
        if (guest) {
          const id = await Storage.getItem('maka.room.read.' + guest.membershipId);
          if (id) boundary = { kind: 'message', id };
        } else {
          const { session } = await props.host.query('agent', 'observe', {
            sessionId: props.sessionId,
          });
          if (session.hasUnread)
            boundary = session.lastReadMessageId
              ? { kind: 'message', id: session.lastReadMessageId }
              : { kind: 'start' };
        }
      } catch (reason) {
        if (alive && ticket === tickets) error.set(reasonText(reason));
      }
      if (alive && ticket === tickets) pendingBoundary = { ticket, boundary };
    })();
    boundaryReady = captured;
    void captured
      .then(() => runTimeline(settleVisitLocked))
      .catch((reason) => {
        if (alive && ticket === tickets && visit().phase === 'capturing') {
          error.set(reasonText(reason));
          readHere(null);
        }
      });
  };

  const endVisit = () => {
    tickets++;
    pendingBoundary = null;
    boundaryReady = null;
    visit.set({ phase: 'away' });
  };

  // Walk from the first loaded row up to `upToSequence` so edits/deletes/reactions refresh in-place without evicting earlier rows.
  const refreshVisibleMetadata = async (
    upToSequence?: number,
    shouldStop?: () => boolean,
  ): Promise<boolean> => {
    if (shouldStop?.()) return false;
    const loaded = messages();
    const first = loaded[0];
    const last = loaded.at(-1);
    if (!first || !last) {
      await loadState();
      return alive && !shouldStop?.();
    }
    const [initial, state] = await Promise.all([
      read({ kind: 'message', messageId: first.id }),
      readState(),
    ]);
    if (!alive || shouldStop?.()) return false;
    publishState(state);
    const stopSeq = upToSequence ?? last.sequence;
    const updated = new Map<string, AgentRoomMessage>();
    let page = initial;
    let previous = 0;
    for (;;) {
      const pageLast = page.items.at(-1);
      if (!pageLast || pageLast.sequence <= previous)
        throw new Error('Room metadata history did not advance.');
      if (page.participants?.length) {
        rememberHistoricalParticipants(page.participants);
        if (!guest) props.rememberParticipants?.(page.participants);
      }
      for (const item of page.items) updated.set(item.id, item);
      if (pageLast.sequence >= stopSeq) break;
      if (!page.after) throw new Error('Room metadata history ended before the loaded window.');
      previous = pageLast.sequence;
      page = await read({ kind: 'after_message', messageId: page.after });
      if (!alive || shouldStop?.()) return false;
    }
    if (updated.size > 0) {
      messages.set(messages().map((item) => updated.get(item.id) ?? item));
    }
    return true;
  };

  // Runs strictly inside `runTimeline` so paging and watch updates never interleave.
  const refreshLocked = async (
    includeMetadata = false,
    targetThrough?: number,
    shouldStop?: () => boolean,
  ): Promise<boolean> => {
    if (shouldStop?.()) return false;
    const current = messages();
    const last = current.at(-1);
    if (after() !== null) {
      if (includeMetadata) return refreshVisibleMetadata(undefined, shouldStop);
      await loadState();
      return alive && !shouldStop?.();
    }
    if (!last) {
      publish(await read({ kind: 'tail' }), 'replace', false);
      if (!alive || shouldStop?.()) return false;
      await loadState();
      return (
        alive &&
        !shouldStop?.() &&
        (targetThrough === undefined || loadedSequence() >= targetThrough)
      );
    }
    let cursor = last.id;
    do {
      if (shouldStop?.()) return false;
      const page = await read({ kind: 'after_message', messageId: cursor });
      if (!alive) return false;
      // Live tail catch-up must keep after() null across intermediate pages so hiding mid-catchup
      // never leaves the room looking like a detached history window on reveal.
      publish(page, 'append', untracked(initialLoaded) && untracked(props.visible), {
        updateAfter: false,
      });
      if (shouldStop?.()) return false;
      if (!page.after) break;
      cursor = page.after;
    } while (alive);
    if (!alive || shouldStop?.()) return false;
    if (includeMetadata) return refreshVisibleMetadata(last.sequence, shouldStop);
    return targetThrough === undefined || loadedSequence() >= targetThrough;
  };

  const refresh = (includeMetadata = false) => runTimeline(() => refreshLocked(includeMetadata));

  const latest = async () => {
    cancelRoomRestore();
    cancelRoomScrollSave();
    pendingScrollId = null;
    lastMeasuredPosition = null;
    clearSessionReadingPosition(props.sessionId);
    try {
      await runTimeline(async () => {
        atEnd.set(true);
        publish(await read({ kind: 'tail' }), 'replace');
        if (alive) list?.scrollToEnd({ animated: !reduceMotion() });
        await loadState();
      });
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    }
  };

  const earlier = async () => {
    if (!before() || loadingEarlier()) return;
    cancelRoomRestore();
    loadingEarlier.set(true);
    try {
      await runTimeline(async () => {
        const cursor = before();
        if (!cursor || !alive) return;
        const page = await read({ kind: 'before_message', messageId: cursor });
        atEnd.set(false);
        publish(page, 'prepend');
      });
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) loadingEarlier.set(false);
    }
  };

  const newer = async () => {
    if (!after() || loadingNewer()) return;
    cancelRoomRestore();
    loadingNewer.set(true);
    try {
      await runTimeline(async () => {
        const cursor = after();
        if (!cursor || !alive) return;
        const page = await read({ kind: 'after_message', messageId: cursor });
        publish(page, 'append');
      });
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) loadingNewer.set(false);
    }
  };

  const flashHighlight = (messageId: string) => {
    const nextTick = untracked(highlightTick) + 1;
    clearTimeout(highlightClearTimer);
    batch(() => {
      highlightedId.set(messageId);
      highlightTick.set(nextTick);
    });
    highlightClearTimer = setTimeout(() => {
      highlightClearTimer = undefined;
      if (
        alive &&
        untracked(highlightedId) === messageId &&
        untracked(highlightTick) === nextTick
      ) {
        highlightedId.set(null);
      }
    }, 1750);
  };

  type RoomRemoteHit = { id: string; sequence: number };
  const roomRemoteHits = signal<readonly RoomRemoteHit[]>([]);
  const roomRemoteSearching = signal(false);
  const roomRemoteHasMore = signal(false);
  const roomRemoteFailed = signal(false);
  let roomRemoteSeq = 0;
  let roomRemoteQuery: string | null = null;
  let roomRemoteCursor: number | null = null;
  let roomRemoteTimer: ReturnType<typeof setTimeout> | undefined;
  const roomSegmentCache = new RowFindSegmentCache();
  cleanup(() => {
    roomRemoteSeq += 1;
    if (roomRemoteTimer !== undefined) {
      clearTimeout(roomRemoteTimer);
      roomRemoteTimer = undefined;
    }
    roomSegmentCache.clear();
  });

  const focusMessage = async (
    messageId: string,
    searchQuery?: string,
    isCurrent: () => boolean = () => true,
  ): Promise<'located' | 'missing' | 'unavailable'> => {
    if (!isCurrent()) return 'unavailable';
    cancelRoomRestore();
    const revealAction = planRoomMessageReveal(roomLayout(), {
      pluginSpaceActive: pluginSpaceActive(),
      chatDrawerOpen: chatDrawerOpen(),
    });
    if (revealAction === 'open-drawer') {
      pendingScrollId = messageId;
      chatDrawerOpen.set(true);
    } else if (revealAction === 'escape-to-chat') {
      pendingScrollId = messageId;
      localEscapedToChat.set(true);
    }
    try {
      const outcome: { status: 'located' | 'missing' | 'unavailable' } = {
        status: 'unavailable',
      };
      await runTimeline(async () => {
        if (!alive || !isCurrent()) return;
        if (!map().has(messageId)) {
          const page = await read({ kind: 'around_message', messageId });
          if (!alive || !isCurrent()) return;
          const hasTarget = page.items.some((item) => item.id === messageId);
          outcome.status = hasTarget ? 'located' : 'missing';
          if (hasTarget) {
            pendingScrollId = messageId;
            if (page.after !== null) atEnd.set(false);
          } else {
            if (pendingScrollId === messageId) pendingScrollId = null;
            if (page.after !== null) atEnd.set(false);
          }
          publish(page, 'replace');
        } else {
          outcome.status = 'located';
          if (!scrollToMessage(messageId)) {
            pendingScrollId = messageId;
          }
        }
      });
      if (!alive || !isCurrent()) return 'unavailable';
      if (outcome.status === 'located') {
        flashHighlight(messageId);
        if (searchQuery?.trim()) {
          roomFind.openFind({
            initialQuery: searchQuery.trim(),
            mode: 'literal',
            preferredEntryKey: messageId,
            focusInput: false,
          });
        }
      }
      return outcome.status;
    } catch (reason) {
      if (pendingScrollId === messageId) pendingScrollId = null;
      if (alive && isCurrent()) error.set(reasonText(reason));
      return 'unavailable';
    }
  };

  const remoteRoomMatches = computed<readonly RemoteFindMatch<string>[]>(() => {
    const hits = roomRemoteHits();
    if (hits.length === 0) return [];
    const loadedMap = map();
    const firstSequence = messages()[0]?.sequence ?? Number.MAX_SAFE_INTEGER;
    const out: RemoteFindMatch<string>[] = [];
    for (const hit of hits) {
      if (loadedMap.has(hit.id)) continue;
      out.push({
        key: hit.id,
        placement: hit.sequence < firstSequence ? 'before' : 'after',
        target: hit.id,
      });
    }
    return out;
  });

  const ROOM_FIND_PAGE_LIMIT = 50;
  const ROOM_FIND_INITIAL_MAX_PAGES = 4;
  const ROOM_FIND_LOAD_MORE_MAX_PAGES = 8;

  const fetchRoomRemotePages = async (
    seq: number,
    query: string,
    maxPages: number,
  ): Promise<boolean> => {
    const byId = new Map<string, RoomRemoteHit>();
    for (const hit of roomRemoteHits()) byId.set(hit.id, hit);
    let cursor = roomRemoteCursor;
    let addedUnloaded = false;
    let pages = 0;
    batch(() => {
      roomRemoteSearching.set(true);
      roomRemoteFailed.set(false);
    });
    try {
      while (pages < maxPages) {
        if (!alive || seq !== roomRemoteSeq) return false;
        const res = await props.host.query('agent', 'roomSearch', {
          sessionId: props.sessionId,
          query,
          limit: ROOM_FIND_PAGE_LIMIT,
          beforeSequence: cursor ?? undefined,
        });
        if (!alive || seq !== roomRemoteSeq) return false;
        pages += 1;
        const loadedMap = map();
        for (const item of res.items) {
          const id = item.message.id;
          if (!byId.has(id)) {
            byId.set(id, { id, sequence: item.message.sequence });
            if (!loadedMap.has(id)) addedUnloaded = true;
          }
        }
        cursor = res.nextBeforeSequence ?? null;
        if (cursor === null || addedUnloaded) break;
      }
      if (!alive || seq !== roomRemoteSeq) return false;
      roomRemoteCursor = cursor;
      const merged = Array.from(byId.values()).sort((a, b) => a.sequence - b.sequence);
      batch(() => {
        roomRemoteHits.set(merged);
        roomRemoteHasMore.set(cursor !== null);
        roomRemoteSearching.set(false);
        roomRemoteFailed.set(false);
      });
      return addedUnloaded;
    } catch {
      if (!alive || seq !== roomRemoteSeq) return false;
      batch(() => {
        roomRemoteSearching.set(false);
        roomRemoteFailed.set(true);
      });
      return false;
    }
  };

  const expandedMessages = new Map<string, Signal<boolean>>();
  const messageExpanded = (messageId: string) => {
    let state = expandedMessages.get(messageId);
    if (!state) {
      state = signal(false);
      expandedMessages.set(messageId, state);
    }
    return state;
  };

  effect(() => {
    const current = map();
    for (const key of expandedMessages.keys()) {
      if (!current.has(key)) expandedMessages.delete(key);
    }
  });

  const roomChatVisible = () =>
    planRoomMessageReveal(roomLayout(), {
      pluginSpaceActive: pluginSpaceActive(),
      chatDrawerOpen: chatDrawerOpen(),
    }) === 'none';

  const roomFind = createConversationFindController<string>({
    isAlive: () => alive,
    isSurfaceActive: () => props.visible() && roomChatVisible(),
    isTextViewSegment: (segmentKey) => !segmentKey.startsWith('inline:'),
    collectSegments: (query, mode, terms, plainTextCache) => {
      roomSegmentCache.prepareQuery(`${mode}\0${query}\0${terms?.join('\x1f') ?? ''}`);
      const activeKeys = new Set<string>();
      const segments: SearchableSegment[] = [];
      const activeEditId = editingMessageId();
      for (const msg of messages()) {
        if (msg.deletedAt || !msg.content.text || msg.id === activeEditId) continue;
        activeKeys.add(msg.id);
        const cached = roomSegmentCache.getOrCompute(
          msg.id,
          msg.author.kind,
          { text: msg.content.text, streaming: false, now: 0, throttleMs: 0 },
          () => {
            const local: SearchableSegment[] = [];
            const isHuman =
              msg.author.kind === 'human' ||
              msg.author.kind === 'guest_human' ||
              msg.author.kind === 'remote_human';
            const inline = isHuman ? roomInlineSegments(msg.content.text) : null;
            if (inline !== null) {
              inline.forEach((seg, idx) => {
                const text = seg.kind === 'text' ? seg.text : seg.label;
                if (!text) return;
                const ranges = findQueryRanges(text, query, mode, terms);
                if (ranges.length > 0) {
                  local.push({
                    entryKey: msg.id,
                    segmentKey: `inline:${idx}`,
                    ranges,
                  });
                }
              });
              return local;
            }
            const baseParts = splitSpecMarkdown(msg.content.text);
            const parts = msg.content.text.includes('maka://room-invite/v1?')
              ? withRoomInvitations(baseParts)
              : baseParts;
            for (const seg of parts) {
              if (seg.kind !== 'markdown' || !seg.text) continue;
              const plain = plainTextCache.getOrCompute(seg.text, true, () =>
                TextView.plainText(
                  TextView.parse(seg.text, { preserveLineBreaks: true }, markdownExtensions),
                ),
              );
              const ranges = findQueryRanges(plain, query, mode, terms);
              if (ranges.length > 0) {
                local.push({
                  entryKey: msg.id,
                  segmentKey: seg.key,
                  ranges,
                });
              }
            }
            return local;
          },
        );
        for (const seg of cached) segments.push(seg);
      }
      roomSegmentCache.prune(activeKeys);
      return segments;
    },
    remoteMatches: remoteRoomMatches,
    remoteSearching: roomRemoteSearching,
    remoteHasMore: roomRemoteHasMore,
    remoteFailed: roomRemoteFailed,
    revealLoaded: (match) => {
      cancelRoomRestore();
      messageExpanded(match.entryKey).set(true);
      if (!scrollToMessage(match.entryKey)) pendingScrollId = match.entryKey;
    },
    revealRemote: async (messageId, _delta, isCurrent) => {
      if (!isCurrent()) return { kind: 'unavailable' };
      const status = await focusMessage(messageId, undefined, isCurrent);
      if (!isCurrent() || status === 'unavailable') return { kind: 'unavailable' };
      if (status === 'missing') return { kind: 'not_visible' };
      messageExpanded(messageId).set(true);
      return { kind: 'revealed', entryKey: messageId };
    },
    loadMoreRemote: async () => {
      if (!alive || !roomRemoteQuery || roomRemoteCursor === null || roomRemoteSearching()) {
        return false;
      }
      return fetchRoomRemotePages(roomRemoteSeq, roomRemoteQuery, ROOM_FIND_LOAD_MORE_MAX_PAGES);
    },
    onClose: (restoreFocus) => {
      roomRemoteSeq += 1;
      roomRemoteQuery = null;
      roomRemoteCursor = null;
      if (roomRemoteTimer !== undefined) {
        clearTimeout(roomRemoteTimer);
        roomRemoteTimer = undefined;
      }
      roomSegmentCache.clear();
      batch(() => {
        roomRemoteHits.set([]);
        roomRemoteSearching.set(false);
        roomRemoteHasMore.set(false);
        roomRemoteFailed.set(false);
      });
      if (restoreFocus && alive && focused()) composer?.focus();
    },
  });

  // Search full durable Room history via roomSearch when the timeline has unloaded pages.
  effect(() => {
    const isActive = roomFind.active();
    const rawQuery = roomFind.query();
    const trimmed = rawQuery.trim();
    const hasUnloaded = Boolean(before() || after());
    if (!isActive || !trimmed || guest) {
      if (roomRemoteTimer !== undefined) {
        clearTimeout(roomRemoteTimer);
        roomRemoteTimer = undefined;
      }
      roomRemoteSeq += 1;
      roomRemoteQuery = null;
      roomRemoteCursor = null;
      untracked(() => {
        roomRemoteHits.set([]);
        roomRemoteSearching.set(false);
        roomRemoteHasMore.set(false);
        roomRemoteFailed.set(false);
      });
      return;
    }
    // Preserve cached roomSearch hits when panning timeline pages for the same query.
    if (roomRemoteQuery === rawQuery) return;
    if (!hasUnloaded) {
      if (roomRemoteTimer !== undefined) {
        clearTimeout(roomRemoteTimer);
        roomRemoteTimer = undefined;
      }
      roomRemoteSeq += 1;
      roomRemoteQuery = null;
      roomRemoteCursor = null;
      untracked(() => {
        roomRemoteHits.set([]);
        roomRemoteSearching.set(false);
        roomRemoteHasMore.set(false);
        roomRemoteFailed.set(false);
      });
      return;
    }
    if (roomRemoteTimer !== undefined) {
      clearTimeout(roomRemoteTimer);
      roomRemoteTimer = undefined;
    }
    const seq = ++roomRemoteSeq;
    roomRemoteQuery = rawQuery;
    roomRemoteCursor = null;
    untracked(() => {
      roomRemoteHits.set([]);
      roomRemoteSearching.set(true);
      roomRemoteHasMore.set(false);
      roomRemoteFailed.set(false);
    });
    roomRemoteTimer = setTimeout(() => {
      roomRemoteTimer = undefined;
      void fetchRoomRemotePages(seq, rawQuery, ROOM_FIND_INITIAL_MAX_PAGES);
    }, 140);
  });

  effect(() => {
    if (!props.visible()) {
      roomRemoteSeq += 1;
      if (roomRemoteTimer !== undefined) {
        clearTimeout(roomRemoteTimer);
        roomRemoteTimer = undefined;
      }
      untracked(() => {
        roomRemoteSearching.set(false);
        roomFind.cancelPending();
        roomFind.clearCache();
      });
    }
  });

  effect(() => {
    if (!props.visible()) {
      untracked(() => roomFind.clearCache());
    }
  });

  const canOpenRoomFind = () =>
    alive &&
    props.visible() &&
    roomChatVisible() &&
    !hasOpenModalSurface() &&
    !membersOpen() &&
    !editingTopic() &&
    !viewer();

  const triggerRoomFind = () => {
    if (!canOpenRoomFind()) return false;
    roomFind.openFind({ focusInput: true });
    return true;
  };

  const detachFind = props.attachFind?.(triggerRoomFind);
  if (detachFind) cleanup(detachFind);

  effect(() => {
    if (!focused() || !canOpenRoomFind()) return;
    return keymap.bind('mod+f', () => void triggerRoomFind(), {
      when: 'always',
      overFocused: true,
    });
  });

  effect(() => {
    if (!roomFind.open() || !focused() || !canOpenRoomFind() || editingMessageId() !== null) {
      return;
    }
    return keymap.bind('escape', () => roomFind.close(true), { when: 'always' });
  });

  const closeStream = async () => {
    const current = stream;
    stream = null;
    if (current) {
      try {
        await current.close();
      } catch {
        // Ignore close errors during reconnect/unmount.
      }
    }
  };

  const readTailForStart = async (): Promise<{
    page: AgentRoomHistoryPage;
    reusedInFlight: boolean;
  }> => {
    if (props.historyCache) {
      let startedFresh = false;
      const page = await props.historyCache.readTail(props.sessionId, 'room', () => {
        startedFresh = true;
        return read({ kind: 'tail' });
      });
      if (page !== null) return { page, reusedInFlight: !startedFresh };
    }
    return { page: await read({ kind: 'tail' }), reusedInFlight: false };
  };

  // Watch revision is a non-monotonic 53-bit fingerprint, so keep the latest arriving frame's
  // exact revision by arrival sequence and never let an aborted older reconcile overwrite it.
  const deferHiddenWatch = (update: DeferredRoomWatch) => {
    if (pendingHiddenWatch === null || update.seq >= pendingHiddenWatch.seq) {
      pendingHiddenWatch = {
        through: Math.max(pendingHiddenWatch?.through ?? 0, update.through),
        revision: update.revision,
        seq: update.seq,
      };
    } else if (update.through > pendingHiddenWatch.through) {
      pendingHiddenWatch = {
        ...pendingHiddenWatch,
        through: update.through,
      };
    }
    props.historyCache?.invalidate(props.sessionId);
  };

  const finalizeInitialLoadLocked = async () => {
    if (!alive || untracked(initialLoaded)) return;
    if (!pendingRestore) initialScrollDone = true;
    initialLoaded.set(true);
    if (!pendingRestore && opensAwayFromTail && atEnd() && after() === null && !holdTail()) {
      list?.scrollToEnd({ animated: false });
    }
    await settleVisitLocked();
    notifyVisualReady();
  };

  const reconcileWatch = async (
    update: DeferredRoomWatch,
    options?: { invalidateCache?: boolean; yieldWhenHidden?: boolean },
  ): Promise<boolean> => {
    if (options?.yieldWhenHidden && !untracked(props.visible)) {
      deferHiddenWatch(update);
      return true;
    }
    if (options?.invalidateCache ?? true) {
      props.historyCache?.invalidate(props.sessionId);
    }
    let yieldedToHidden = false;
    const shouldStop = options?.yieldWhenHidden
      ? () => {
          if (!alive || untracked(props.visible)) return false;
          yieldedToHidden = true;
          return true;
        }
      : undefined;
    const ok = await applyRoomWatchUpdate(watchState, update, {
      hasAfterCursor: () => after() !== null,
      loadedThrough: loadedSequence,
      onThrough: (nextThrough) => throughSignal.set(Math.max(throughSignal(), nextThrough)),
      onUnseenDelta: (delta) => unseenCount.set(unseenCount() + delta),
      appendNew: (refreshExisting, targetThrough) =>
        refreshLocked(refreshExisting, targetThrough, shouldStop),
      refreshExisting: () => refreshVisibleMetadata(undefined, shouldStop),
    });
    if (!ok && yieldedToHidden && alive) {
      deferHiddenWatch(update);
      return true;
    }
    return ok;
  };

  const flushHiddenWatch = () => {
    const deferred = pendingHiddenWatch;
    if (deferred === null || (!untracked(initialLoaded) && !untracked(ready))) return;
    pendingHiddenWatch = null;
    void runTimeline(async () => {
      const ok = await reconcileWatch(deferred, { yieldWhenHidden: true });
      if (ok && alive && !untracked(initialLoaded) && untracked(props.visible)) {
        await finalizeInitialLoadLocked();
      }
      return ok;
    })
      .then((ok) => {
        if (!ok && alive) void start(true);
      })
      .catch(() => {
        if (alive) void start(true);
      });
  };

  let wasShown = false;
  effect(() => {
    const shownNow = props.visible();
    if (shownNow && !wasShown) {
      untracked(flushHiddenWatch);
    }
    wasShown = shownNow;
  });

  let wasVisible = false;
  effect(() => {
    const visible = viewing();
    if (visible !== wasVisible) {
      wasVisible = visible;
      untracked(() => {
        if (visible) {
          flushHiddenWatch();
          beginVisit();
        } else {
          void persistRoomScrollPosition();
          endVisit();
        }
      });
    }
    const tail = messages().at(-1)?.id;
    if (
      !visible ||
      !initialLoaded() ||
      visit().phase !== 'reading' ||
      !atEnd() ||
      after() !== null ||
      !tail ||
      lastMarked === tail
    )
      return;
    lastMarked = tail;
    const mark = guest
      ? Storage.setItem('maka.room.read.' + guest.membershipId, tail)
      : props.host
          .control('markRead', { sessionId: props.sessionId, messageId: tail })
          .then(({ reply }) => roomResult(reply));
    void mark.catch((reason) => {
      if (alive) {
        lastMarked = null;
        error.set(reasonText(reason));
      }
    });
  });

  let immediateRetry = true;
  const start = async (force = false) => {
    if (connecting()) return;
    if (stream && !force) return;
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = undefined;
    }
    connecting.set(true);
    let retryNow = false;
    let retryDelayMs: number | null = null;
    let startActive = true;
    try {
      if (stream) {
        await closeStream();
      }
      if (!alive) return;

      const openWatch = () =>
        guest
          ? props.host.subscribe('agent', 'watchRoom', { sessionId: props.sessionId })
          : props.host.subscribe('agent', 'watch', {
              sessionId: props.sessionId,
              after: 0,
            });

      let watchFirstArrived = false;
      // Launch watch concurrently with history, roomState, and boundary observe so cold room opens
      // never stall behind subscribe + first watch frame before fetching timeline content.
      const watchResultPromise = (async () => {
        try {
          const opened = await openWatch();
          if (!alive || !startActive) {
            await opened.close().catch(() => {});
            return { ok: true as const, opened, first: null };
          }
          stream = opened;
          const first = await opened.next();
          watchFirstArrived = true;
          return { ok: true as const, opened, first };
        } catch (reason) {
          return { ok: false as const, reason };
        }
      })();

      const didInitialLoad = !untracked(initialLoaded);
      let historyReadStartedAfterWatchFirst = false;
      let roomStateStartedAfterWatchFirst = false;
      let usedPrefetchedTail = false;
      let watchSettledBeforeInitialPublish = false;
      let initialSettledOnFirstPublish = false;
      if (didInitialLoad) {
        const knownSaved = readingPositionKnown && !initialScrollDone ? peekedRestore : null;
        if (readingPositionKnown) {
          const cachedTail = !ready()
            ? (props.historyCache?.get(props.sessionId, 'room') ?? null)
            : null;
          if (knownSaved) {
            pendingRestore = knownSaved;
            atEnd.set(false);
          }
          if (canHydrateRoomTailFromCache(cachedTail, knownSaved)) {
            publish(cachedTail, 'replace', false, { advanceWatchThrough: false });
            notifyVisualReady();
          }
        }
        const cacheGeneration = props.historyCache?.generation(props.sessionId);
        const fetchTailPage = async (): Promise<AgentRoomHistoryPage> => {
          const result = await readTailForStart();
          if (result.reusedInFlight) usedPrefetchedTail = true;
          return result.page;
        };
        const readAroundOrFallbackTail = async (
          messageId: string,
          existingTail?: AgentRoomHistoryPage,
        ): Promise<{
          page: AgentRoomHistoryPage;
          matched: boolean;
          definitiveMissing: boolean;
        }> => {
          try {
            const around = await read({ kind: 'around_message', messageId });
            if (around.items.some((message) => message.id === messageId)) {
              return { page: around, matched: true, definitiveMissing: false };
            }
            return {
              page: existingTail ?? (await fetchTailPage()),
              matched: false,
              definitiveMissing: true,
            };
          } catch (reason) {
            if (isMissingHistoryAnchorError(reason)) {
              return {
                page: existingTail ?? (await fetchTailPage()),
                matched: false,
                definitiveMissing: true,
              };
            }
            if (!isObservationCancelled(reason) && !isTransientHistoryReadError(reason)) {
              const tailPage = await fetchTailPage();
              return { page: tailPage, matched: false, definitiveMissing: false };
            }
            throw reason;
          }
        };
        const loadInitialPage = async (): Promise<AgentRoomHistoryPage> => {
          let saved = knownSaved;
          if (!readingPositionKnown && !initialScrollDone) {
            saved = await loadRoomReadingPosition(props.sessionId);
            if (!alive) return { items: [], through: 0, before: null, after: null };
            if (saved) {
              pendingRestore = saved;
              atEnd.set(false);
            } else {
              atEnd.set(true);
            }
          }
          historyReadStartedAfterWatchFirst = watchFirstArrived;
          if (!saved) return fetchTailPage();
          if (saved.nearTail) {
            const tailPage = await fetchTailPage();
            if (tailPage.items.some((message) => message.id === saved.messageId)) return tailPage;
            const resolved = await readAroundOrFallbackTail(saved.messageId, tailPage);
            if (resolved.matched) return resolved.page;
            if (resolved.definitiveMissing) clearSessionReadingPosition(props.sessionId);
            cancelRoomRestore();
            degradedToTail = !resolved.definitiveMissing;
            atEnd.set(true);
            return resolved.page;
          }
          const resolved = await readAroundOrFallbackTail(saved.messageId);
          if (resolved.matched) return resolved.page;
          if (resolved.definitiveMissing) clearSessionReadingPosition(props.sessionId);
          cancelRoomRestore();
          degradedToTail = !resolved.definitiveMissing;
          atEnd.set(true);
          return resolved.page;
        };
        const loadInitialState = () => {
          roomStateStartedAfterWatchFirst = watchFirstArrived;
          return readState();
        };

        // Knowing the visit's read position before the first layout keeps the tail from flashing.
        const [page, state] = await Promise.all([
          loadInitialPage(),
          loadInitialState(),
          boundaryReady,
        ]);
        if (!alive) return;
        watchSettledBeforeInitialPublish = watchFirstArrived;
        if (!usedPrefetchedTail && page.after === null && cacheGeneration !== undefined) {
          props.historyCache?.setIfGeneration(
            props.sessionId,
            'room',
            page,
            estimateRoomHistoryPageChars(page),
            cacheGeneration,
          );
        }
        await runTimeline(async () => {
          if (!alive) return;
          if (usedPrefetchedTail) {
            // Reused in-flight hover prefetch may predate recent messages; paint immediately like
            // SWR preview, but defer initialLoaded and unread settlement until watch catches up.
            batch(() => {
              publishState(state);
              publish(page, 'replace', false, { advanceWatchThrough: false });
              error.set('');
              streamBroken.set(false);
            });
            notifyVisualReady();
            return;
          }
          initialSettledOnFirstPublish = true;
          if (!pendingRestore) initialScrollDone = true;
          batch(() => {
            publishState(state);
            publish(page, 'replace');
            error.set('');
            streamBroken.set(false);
            initialLoaded.set(true);
          });
          if (!pendingRestore && opensAwayFromTail && atEnd() && after() === null && !holdTail()) {
            list?.scrollToEnd({ animated: false });
          }
          await settleVisitLocked();
          notifyVisualReady();
        });
        if (!alive) return;
      }

      const watchResult = await watchResultPromise;
      if (!alive) return;
      if (!watchResult.ok) throw watchResult.reason;
      const { opened, first } = watchResult;
      if (first === null)
        throw immediateRetry
          ? new Error('client subscription cancelled')
          : new Error(tr('Live updates ended.'));
      if ('kind' in first && first.kind !== 'room') throw new Error(tr('Live updates ended.'));
      if (guest) guestLink.set(('link' in first ? first.link : null) ?? null);

      const firstUpdate: DeferredRoomWatch = {
        through: first.through,
        revision: first.revision,
        seq: ++watchArrivalSeq,
      };
      const initialOk = await runTimeline(async () => {
        if (!untracked(props.visible)) {
          deferHiddenWatch(firstUpdate);
          return true;
        }
        const emptyRoomAligned =
          didInitialLoad &&
          !usedPrefetchedTail &&
          watchSettledBeforeInitialPublish &&
          messages().length === 0 &&
          first.through === 0;
        const historyAligned =
          didInitialLoad &&
          !usedPrefetchedTail &&
          (emptyRoomAligned ||
            (historyReadStartedAfterWatchFirst && first.through <= watchState.through));
        if (historyAligned) {
          if (!roomStateStartedAfterWatchFirst) {
            await loadState({ reloadLayout: !emptyRoomAligned });
            if (!alive) return false;
          }
          watchState.revision = first.revision;
          throughSignal.set(Math.max(throughSignal(), first.through));
          return true;
        }
        const invalidateCache = !didInitialLoad || usedPrefetchedTail;
        const ok = await reconcileWatch(firstUpdate, {
          invalidateCache,
          yieldWhenHidden: true,
        });
        if (!ok || !alive) return ok;
        if (didInitialLoad && !initialSettledOnFirstPublish && untracked(props.visible)) {
          initialSettledOnFirstPublish = true;
          await finalizeInitialLoadLocked();
        }
        return true;
      });
      if (!initialOk && alive) throw new Error(tr('Live updates ended.'));
      if (!alive) return;
      batch(() => {
        error.set('');
        streamBroken.set(false);
        connecting.set(false);
      });
      reconnectBackoff = 1000;
      for (;;) {
        const update = await opened.next();
        if (!alive) break;
        if (update === null)
          throw immediateRetry
            ? new Error('client subscription cancelled')
            : new Error(tr('Live updates ended.'));
        immediateRetry = true;
        if (!('kind' in update) || update.kind === 'room') {
          if (guest) {
            guestLink.set(('link' in update ? update.link : null) ?? null);
            if (
              pendingHiddenWatch === null &&
              update.through === watchState.through &&
              update.revision === watchState.revision
            ) {
              continue;
            }
          }
          const incoming: DeferredRoomWatch = {
            through: update.through,
            revision: update.revision,
            seq: ++watchArrivalSeq,
          };
          if (!untracked(props.visible)) {
            deferHiddenWatch(incoming);
            continue;
          }
          const ok = await runTimeline(() => reconcileWatch(incoming, { yieldWhenHidden: true }));
          if (!ok && alive) throw new Error(tr('Live updates ended.'));
        }
      }
    } catch (reason) {
      if (alive) {
        if (immediateRetry && isObservationCancelled(reason)) {
          immediateRetry = false;
          retryNow = true;
        } else {
          error.set(reasonText(reason));
          streamBroken.set(true);
          guestLink.set(null);
          if (guest) props.onGuestUnavailable?.();
          retryDelayMs = reconnectBackoff;
          reconnectBackoff = Math.min(reconnectBackoff * 2, 10_000);
        }
      }
    } finally {
      startActive = false;
      await closeStream();
      connecting.set(false);
    }
    if (!alive) return;
    if (retryNow) {
      void start(true);
    } else if (retryDelayMs !== null) {
      reconnectTimer = setTimeout(() => {
        reconnectTimer = undefined;
        if (alive) void start(true);
      }, retryDelayMs);
    }
  };
  void start();

  cleanup(() => {
    persistRoomScrollPositionSync();
    alive = false;
    if (reconnectTimer) clearTimeout(reconnectTimer);
    if (highlightClearTimer) clearTimeout(highlightClearTimer);
    pendingHiddenWatch = null;
    pendingScrollId = null;
    reactionBursts.set(new Map());
    rise.stop();
    fade.stop();
    void closeStream();
  });

  const clearReactionBurst = (messageId: string, emoji: string) => {
    const key = messageId + ':' + emoji;
    if (!reactionBursts().has(key)) return;
    const bursts = new Map(reactionBursts());
    bursts.delete(key);
    reactionBursts.set(bursts);
  };

  const toggleReaction = (messageId: string, emoji: string) => {
    const target = messages().find((m) => m.id === messageId);
    if (!target || target.deletedAt) return;
    const hadHuman = Boolean(
      target.reactions?.some((r) => r.emoji === emoji && r.actors.some((a) => a.kind === 'human')),
    );
    const wantAdd = !hadHuman;
    if (wantAdd && motionEnabled()) {
      const key = messageId + ':' + emoji;
      const bursts = new Map(reactionBursts());
      bursts.set(key, (bursts.get(key) ?? 0) + 1);
      reactionBursts.set(bursts);
    }
    messages.set(applyHumanReaction(messages(), messageId, emoji, wantAdd));
    void props.host
      .control('roomManage', {
        sessionId: props.sessionId,
        action: { kind: 'react', messageId, emoji, add: wantAdd },
      })
      .then(({ reply }) => {
        roomResult<RoomManageOutput>(reply);
        props.historyCache?.invalidate(props.sessionId);
      })
      .catch((reason) => {
        if (alive) {
          messages.set(applyHumanReaction(messages(), messageId, emoji, !wantAdd));
          clearReactionBurst(messageId, emoji);
          error.set(reasonText(reason));
        }
      });
  };

  const togglePin = (messageId: string, pinned: boolean) => {
    const target = messages().find((m) => m.id === messageId);
    if (!target || target.deletedAt) return;
    void props.host
      .control('roomManage', {
        sessionId: props.sessionId,
        action: { kind: pinned ? 'pin' : 'unpin', messageId },
      })
      .then(({ reply }) => {
        roomResult(reply);
        props.historyCache?.invalidate(props.sessionId);
        if (!alive) return;
        messages.set(messages().map((m) => (m === target ? { ...m, pinned } : m)));
        return runTimeline(loadState);
      })
      .catch((reason) => {
        if (alive) error.set(reasonText(reason));
      });
  };

  const saveEdit = async () => {
    const id = editingMessageId();
    const nextText = editDraft();
    if (!id || !nextText.trim() || savingEdit()) return;
    savingEdit.set(true);
    try {
      roomResult<RoomManageOutput>(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: { kind: 'edit_message', messageId: id, text: nextText },
          })
        ).reply,
      );
      if (!alive) return;
      props.historyCache?.invalidate(props.sessionId);
      editingMessageId.set(null);
      editDraft.set('');
      // Re-read inside the serial queue instead of patching from the RPC snapshot so a late
      // edit receipt can never overwrite a newer concurrent retraction or edit.
      await runTimeline(() => refreshVisibleMetadata());
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) savingEdit.set(false);
    }
  };

  const deleteMessage = (messageId: string) => {
    void props.host
      .control('roomManage', {
        sessionId: props.sessionId,
        action: { kind: 'delete_message', messageId },
      })
      .then(({ reply }) => {
        roomResult<RoomManageOutput>(reply);
        props.historyCache?.invalidate(props.sessionId);
        return runTimeline(() => refreshVisibleMetadata());
      })
      .catch((reason) => {
        if (alive) error.set(reasonText(reason));
      });
  };

  const stoppingMessageIds = signal<Set<string>>(new Set());

  const stopMessage = (messageId: string) => {
    if (stoppingMessageIds().has(messageId)) return;
    stoppingMessageIds.set(new Set([...stoppingMessageIds(), messageId]));
    void (async () => {
      try {
        const result = roomResult<RoomManageOutput>(
          (
            await props.host.control('roomManage', {
              sessionId: props.sessionId,
              action: {
                kind: 'stop_message',
                messageId,
              },
            })
          ).reply,
        );
        if (!alive) return;
        if (result.kind === 'message_stopped') {
          messages.set(messages().map((m) => (m.id === result.message.id ? result.message : m)));
        }
        await runTimeline(() => refreshVisibleMetadata());
      } catch (reason) {
        if (alive) error.set(reasonText(reason));
      } finally {
        if (alive) {
          const next = new Set(stoppingMessageIds());
          next.delete(messageId);
          stoppingMessageIds.set(next);
        }
      }
    })();
  };

  const saveTopic = async () => {
    try {
      roomResult<RoomManageOutput>(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: { kind: 'set_topic', topic: topicDraft().trim() },
          })
        ).reply,
      );
      editingTopic.set(false);
      await runTimeline(loadState);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    }
  };

  const setDefaultResponder = async (memberSessionId: string | null) => {
    const result = roomResult<RoomManageOutput>(
      (
        await props.host.control('roomManage', {
          sessionId: props.sessionId,
          action: { kind: 'set_default_responder', memberSessionId },
        })
      ).reply,
    );
    if (alive && result.kind === 'default_responder_updated') {
      defaultResponder.set(result.defaultResponder ?? null);
    }
    await runTimeline(loadState);
  };

  const dayLabelOf = (at: number) => dayLabel(at);

  const scheduledCount = () => roomScheduleCount();
  const openScheduledPanel = () => {
    if (!canManageSchedules()) return;
    if (canDockInspector() && !pluginSpaceActive()) {
      inspectorTab.set('scheduled');
      setInspectorOpen(true);
    } else {
      schedulesDialog.set(true);
    }
  };
  const openScheduleEditor = (taskId: string | null) => {
    if (!canManageSchedules()) return;
    schedulesDialog.set(false);
    scheduleEditor.set({ taskId });
  };
  const roomMenuExtras = () => (
    <>
      <If when={canManageSchedules()}>
        <RoomMenuItem
          label={
            scheduledCount() > 0
              ? tr('Scheduled messages ({count})', { count: scheduledCount() })
              : tr('Scheduled messages')
          }
          select={openScheduledPanel}
        />
      </If>
      <If when={!guest}>
        <RoomMenuItem
          label={tr('Edit room topic')}
          select={() => {
            topicDraft.set(topic());
            editingTopic.set(true);
          }}
        />
      </If>
      <RoomMenuItem label={tr('Room spaces')} select={openSpaces} />
      <RoomMenuItem label={tr('Room members')} select={() => membersOpen.set(true)} />
    </>
  );

  const ROOM_INSPECTOR_WIDTH = 264;
  const roomInspectorMotion = inspectorPanelMotionProps('docked');
  const inspectorEntryAnimated = signal(false);
  const setInspectorOpen = (next: boolean) => {
    inspectorEntryAnimated.set(true);
    inspectorOpen.set(next);
  };
  let inspectorSlot: ViewRef | undefined;
  let lastInspectorLayout = untracked(() => ({
    dockable: canDockInspector() && !pluginSpaceActive(),
    shown: showInspector(),
  }));
  effect(() => {
    const next = {
      dockable: canDockInspector() && !pluginSpaceActive(),
      shown: showInspector(),
    };
    const prev = lastInspectorLayout;
    lastInspectorLayout = next;
    if (prev.dockable !== next.dockable) {
      inspectorEntryAnimated.set(false);
      return;
    }
    if (
      prev.shown === next.shown ||
      platform.idiom === 'terminal' ||
      reduceMotion() ||
      !untracked(props.visible)
    ) {
      return;
    }
    inspectorSlot?.animateLayout(inspectorLayoutTransition(next.shown));
  });

  return (
    <BodyImageGalleryProvider value={bodyGallery}>
      <RoomSeats.Provider value={seatId}>
        <View
          onFocusIn={() => focused.set(true)}
          onFocusOut={() => focused.set(false)}
          style={{
            flex: 1,
            minHeight: 0,
            opacity: fade,
            transform: [{ translateY: rise }],
          }}
        >
          <If when={Boolean(props.browser)}>
            <Header
              title={props.title?.() ?? tr('Rooms')}
              subtitle={topic() || undefined}
              browser={props.browser!()}
              commands={() => {}}
              actions={
                <RoomHeaderControls
                  guest={Boolean(guest)}
                  hostName={guest?.hostName}
                  link={guest ? guestLink : undefined}
                  reconnecting={() =>
                    Boolean(guest) && (streamBroken() || (connecting() && !guestLink()))
                  }
                  inspectorOpen={showInspector}
                  connectionOpen={() => showInspector() && inspectorTab() === 'connection'}
                  onToggleInspector={
                    canDockInspector() && !pluginSpaceActive()
                      ? () => setInspectorOpen(!inspectorOpen())
                      : undefined
                  }
                  onOpenConnection={
                    canDockInspector() && !pluginSpaceActive()
                      ? () => {
                          if (showInspector() && inspectorTab() === 'connection') {
                            setInspectorOpen(false);
                            return;
                          }
                          inspectorTab.set('connection');
                          setInspectorOpen(true);
                        }
                      : undefined
                  }
                  sessionId={props.sessionId}
                  host={props.host}
                  members={members}
                  pinned={pinnedMessages}
                  inspecting={inspectedMemberId}
                  name={name}
                  spaceLabel={activeSpaceTitle}
                  spacePluginActive={pluginSpaceActive}
                  returnToSpaceLabel={() => (escapedFromPlugin() ? primarySpaceTitle() : null)}
                  onReturnToSpace={() => localEscapedToChat.set(false)}
                  onOpenSpaces={openSpaces}
                  onOpenAgent={toggleAgent}
                  onOpenMembers={() => membersOpen.set(true)}
                  onJump={(id, searchText) => void focusMessage(id, searchText)}
                  onUnpin={(id) => togglePin(id, false)}
                  menuItems={props.roomMenuItems?.(roomMenuExtras())}
                />
              }
            />
          </If>

          <View
            style={{
              flex: 1,
              minHeight: 0,
              flexDirection: 'row',
            }}
          >
            <If when={pluginSpaceActive()}>
              <View style={{ flex: 1, minHeight: 0, overflow: 'hidden' }}>
                <RoomSpaceStage
                  host={props.host}
                  roomId={props.sessionId}
                  spaceId={pluginSpaceId()!}
                  packageRevision={activePackageRevision()}
                  title={primarySpaceTitle()}
                  hasChatDrawer={hasChatSpace(roomLayout())}
                  chatDrawerOpen={chatDrawerOpen}
                  onToggleChatDrawer={() => chatDrawerOpen.set(!chatDrawerOpen())}
                  onEscape={escapePluginSpace}
                />
              </View>
            </If>

            <View
              style={{
                flex: pluginSpaceActive() ? 'none' : 1,
                width: pluginSpaceActive() ? 360 : 'auto',
                minWidth: 0,
                minHeight: 0,
                flexDirection: 'column',
                display:
                  !pluginSpaceActive() || (hasChatSpace(roomLayout()) && chatDrawerOpen())
                    ? 'flex'
                    : 'none',
                borderLeftWidth: pluginSpaceActive() ? lineWidth() : 0,
                borderLeftColor: C.line,
              }}
            >
              <If when={streamBroken() && messages().length > 0 && !appUpdater.isInstalling()}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 8,
                    paddingHorizontal: 16,
                    paddingVertical: 8,
                    backgroundColor: C.surface,
                    borderBottomWidth: lineWidth(),
                    borderBottomColor: C.lineSoft,
                  }}
                >
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      flex: 1,
                      minWidth: 0,
                    }}
                  >
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: C.warning,
                      }}
                    />
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.text, flex: 1 },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {tr('Reconnecting…')}
                    </Text>
                  </View>
                  <Button
                    accessibilityLabel={tr('Retry')}
                    disabled={connecting()}
                    onPress={() => void start(true)}
                    style={{
                      height: 24,
                      paddingHorizontal: 8,
                      borderRadius: radius(6),
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                      justifyContent: 'center',
                    }}
                    focusStyle={quietFocusStyle()}
                  >
                    <Text
                      style={{
                        ...captionTextStyle,
                        fontWeight: fontWeights.medium,
                        color: C.text,
                      }}
                    >
                      {tr('Retry')}
                    </Text>
                  </Button>
                </View>
              </If>
              <If when={platform.idiom === 'terminal' && roomFind.active()}>
                <ConversationFindBar
                  active={roomFind.active}
                  focusSeq={roomFind.focusSeq}
                  query={roomFind.query}
                  count={roomFind.count}
                  current={roomFind.current}
                  searching={roomFind.searching}
                  hasMore={roomFind.hasMore}
                  failed={roomFind.failed}
                  onChange={roomFind.setQuery}
                  onStep={roomFind.step}
                  onClose={roomFind.close}
                />
              </If>
              <View style={{ flex: 1, minHeight: 0, position: 'relative' }}>
                <List
                  accessibilityLabel={tr('Room messages')}
                  ref={(node) => {
                    list = node;
                  }}
                  each={messages()}
                  keyExtractor={(message) => message.id}
                  estimatedItemSize={76}
                  initialScrollAtEnd={!opensAwayFromTail}
                  maintainVisibleContentPosition={
                    atEnd() &&
                    after() === null &&
                    !holdTail() &&
                    pendingScrollId === null &&
                    pendingRestore === null
                      ? { autoscrollToBottomThreshold: ROOM_AT_END_THRESHOLD }
                      : {}
                  }
                  style={{ flex: 1, minHeight: 0 }}
                  contentStyle={{
                    paddingHorizontal: 24,
                    paddingVertical: ROOM_CONTENT_PADDING_VERTICAL,
                  }}
                  onLayout={({ bounds }) => {
                    if (!untracked(props.visible) || bounds.size.height <= 0) return;
                    viewportHeight = bounds.size.height;
                    if (pendingRestore) tryApplyRestore();
                    else if (pendingScrollId) scrollToMessage(pendingScrollId);
                    tryPlace();
                  }}
                  onContentSizeChange={() => {
                    if (!untracked(props.visible)) return;
                    if (pendingRestore) tryApplyRestore();
                    else if (pendingScrollId) scrollToMessage(pendingScrollId);
                    else if (holdTail()) tryPlace();
                  }}
                  onScrollDragStart={() => {
                    cancelRoomRestore();
                    pendingScrollId = null;
                    stopPlacing();
                  }}
                  onScrollIntent={() => {
                    cancelRoomRestore();
                    pendingScrollId = null;
                    stopPlacing();
                  }}
                  onScroll={(event) => {
                    if (!untracked(props.visible)) return;
                    viewportHeight = event.size.height;
                    if (pendingRestore === null && !positionUnsettled()) {
                      atEnd.set(
                        event.offset.y >=
                          event.contentSize.height - event.size.height - ROOM_AT_END_THRESHOLD,
                      );
                      scheduleRoomScrollSave();
                    }
                  }}
                  onScrollEnd={() => {
                    if (!untracked(props.visible)) return;
                    if (pendingRestore === null && !positionUnsettled()) {
                      void persistRoomScrollPosition();
                    }
                  }}
                  header={() => (
                    <View style={{ width: '100%', maxWidth: 912, alignSelf: 'center' }}>
                      <If when={before()}>
                        <Button
                          accessibilityLabel={tr('Earlier messages')}
                          disabled={loadingEarlier()}
                          onPress={() => void earlier()}
                          style={{ ...controlStyle(), alignSelf: 'center', marginBottom: 12 }}
                        >
                          <Text style={{ ...captionTextStyle, color: C.secondary }}>
                            {tr('Earlier messages')}
                          </Text>
                        </Button>
                      </If>
                    </View>
                  )}
                  empty={() => (
                    <View style={{ width: '100%', maxWidth: 912, alignSelf: 'center' }}>
                      <If when={initialSurface().kind === 'loading'}>
                        <View style={{ paddingVertical: 40, gap: 18 }}>
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                            <LoadingIndicator size={14} color={C.muted} />
                            <Text style={{ ...captionTextStyle, color: C.muted }}>
                              {guest && streamBroken() ? tr('Reconnecting…') : tr('Connecting…')}
                            </Text>
                          </View>
                          <View style={{ gap: 14, opacity: 0.55 }}>
                            <View
                              style={{ flexDirection: 'row', gap: 10, alignItems: 'flex-start' }}
                            >
                              <View
                                style={{
                                  width: 28,
                                  height: 28,
                                  borderRadius: 14,
                                  backgroundColor: C.raised,
                                }}
                              />
                              <View style={{ flex: 1, gap: 6 }}>
                                <View
                                  style={{
                                    width: 96,
                                    height: 11,
                                    borderRadius: radius(4),
                                    backgroundColor: C.raised,
                                  }}
                                />
                                <View
                                  style={{
                                    width: '68%',
                                    height: 14,
                                    borderRadius: radius(4),
                                    backgroundColor: C.surface,
                                  }}
                                />
                              </View>
                            </View>
                            <View
                              style={{ flexDirection: 'row', gap: 10, alignItems: 'flex-start' }}
                            >
                              <View
                                style={{
                                  width: 28,
                                  height: 28,
                                  borderRadius: 14,
                                  backgroundColor: C.raised,
                                }}
                              />
                              <View style={{ flex: 1, gap: 6 }}>
                                <View
                                  style={{
                                    width: 120,
                                    height: 11,
                                    borderRadius: radius(4),
                                    backgroundColor: C.raised,
                                  }}
                                />
                                <View
                                  style={{
                                    width: '52%',
                                    height: 14,
                                    borderRadius: radius(4),
                                    backgroundColor: C.surface,
                                  }}
                                />
                              </View>
                            </View>
                          </View>
                        </View>
                      </If>

                      <If when={initialError() !== null}>
                        <RegionEmptyError
                          tone="danger"
                          title={initialError()?.message ?? ''}
                          detail={initialError()?.reconnecting ? tr('Reconnecting…') : undefined}
                          action={{
                            label: tr('Retry'),
                            disabled: connecting(),
                            onPress: () => void start(true),
                          }}
                          style={{ paddingVertical: 72 }}
                        />
                      </If>

                      <If when={ready() && messages().length === 0 && visibleSending() === null}>
                        <RoomEmptySeating
                          sessionId={props.sessionId}
                          members={members}
                          name={name}
                          onOpenAgent={openAgent}
                          onOpenMembers={() => membersOpen.set(true)}
                        />
                      </If>
                    </View>
                  )}
                  footer={() => (
                    <View style={{ width: '100%', maxWidth: 912, alignSelf: 'center' }}>
                      <If when={visibleSending() !== null}>
                        {(() => {
                          const outgoing = () =>
                            visibleSending() ?? sending()?.message ?? SENDING_PLACEHOLDER;
                          const prev = () => messages().at(-1);
                          const sameDayAsPrev = computed(() => {
                            const p = prev();
                            if (!p) return false;
                            const tz = currentTimeZone();
                            return roomDayKey(p.at, tz) === roomDayKey(outgoing().at, tz);
                          });
                          const continuation = computed(
                            () =>
                              sameDayAsPrev() &&
                              isSameDayGroupContinuation(prev(), outgoing(), seatId),
                          );
                          return (
                            <RoomMessageRow
                              guest={guest}
                              sending
                              sessionId={props.sessionId}
                              avatarId={avatarId}
                              through={throughSignal}
                              message={outgoing}
                              isFirst={() => messages().length === 0}
                              isContinuation={continuation}
                              showDateDivider={() => !sameDayAsPrev()}
                              dayLabel={() => dayLabelOf(outgoing().at)}
                              isLive={() => true}
                              isHighlighted={() => false}
                              highlightTick={() => 0}
                              isEditing={() => false}
                              editDraft={() => ''}
                              setEditDraft={() => {}}
                              inspecting={() => null}
                              repliedMessage={() =>
                                outgoing().replyTo ? map().get(outgoing().replyTo!) : undefined
                              }
                              name={name}
                              burstFor={() => 0}
                              onReply={() => {}}
                              onJump={(id) => void focusMessage(id)}
                              onReact={() => {}}
                              onTogglePin={() => {}}
                              onStartEdit={() => {}}
                              onSaveEdit={() => {}}
                              onCancelEdit={() => {}}
                              onDelete={() => {}}
                              onOpenAgent={openAgent}
                              onOpenLink={openLink}
                              onPreviewImage={previewRoomImage}
                              onOpenAttachment={props.openAttachment}
                              onUserScroll={() => {}}
                            />
                          );
                        })()}
                      </If>

                      <If when={after()}>
                        <Button
                          accessibilityLabel={tr('Newer messages')}
                          disabled={loadingNewer()}
                          onPress={() => void newer()}
                          style={{ ...controlStyle(), alignSelf: 'center', marginTop: 12 }}
                        >
                          <Text style={{ ...captionTextStyle, color: C.secondary }}>
                            {tr('Newer messages')}
                          </Text>
                        </Button>
                      </If>

                      <RoomWorkingFooter
                        sessionId={props.sessionId}
                        members={members}
                        onOpenAgent={openAgent}
                      />
                    </View>
                  )}
                >
                  {(message, index) => {
                    // NSH <List> recycles cells across rows; derive all row props reactively from message()/index().
                    const prev = () => (index() > 0 ? messages()[index() - 1] : undefined);
                    const sameDayAsPrev = computed(() => {
                      const p = prev();
                      if (!p) return false;
                      const tz = currentTimeZone();
                      return roomDayKey(p.at, tz) === roomDayKey(message().at, tz);
                    });
                    const showDate = () => !sameDayAsPrev();
                    const startsNew = () => firstUnreadId() === message().id;
                    const continuation = computed(
                      () =>
                        !startsNew() &&
                        sameDayAsPrev() &&
                        isSameDayGroupContinuation(prev(), message(), seatId),
                    );
                    const bindSearch = computed(() => roomFind.bindOwner(message().id));
                    return (
                      <View style={{ width: '100%', maxWidth: 912, alignSelf: 'center' }}>
                        <RoomMessageRow
                          guest={guest}
                          sessionId={props.sessionId}
                          avatarId={avatarId}
                          roomTitle={props.title}
                          multiSelect={batchExport.selection}
                          through={throughSignal}
                          message={message}
                          isFirst={() => index() === 0}
                          isContinuation={continuation}
                          showDateDivider={showDate}
                          showNewDivider={startsNew}
                          dayLabel={() => dayLabelOf(message().at)}
                          isLive={() => liveAddedIds.has(message().id)}
                          isHighlighted={() => highlightedId() === message().id}
                          highlightTick={highlightTick}
                          bindSearch={bindSearch()}
                          highlightPreview={roomFind.highlightPreview}
                          isExpanded={() => messageExpanded(message().id)()}
                          setExpanded={(value) => {
                            const state = messageExpanded(message().id);
                            if (state() !== value) state.set(value);
                          }}
                          isEditing={() => editingMessageId() === message().id}
                          isSavingEdit={savingEdit}
                          editDraft={editDraft}
                          setEditDraft={(v) => editDraft.set(v)}
                          inspecting={inspectedMemberId}
                          repliedMessage={() =>
                            message().replyTo ? map().get(message().replyTo!) : undefined
                          }
                          name={name}
                          burstFor={(emoji) =>
                            reactionBursts().get(message().id + ':' + emoji) ?? 0
                          }
                          onBurstDone={(emoji) => clearReactionBurst(message().id, emoji)}
                          onLiveAnimated={(id) => liveAddedIds.delete(id)}
                          onError={(reason) => error.set(reasonText(reason))}
                          onReply={(msg) => composer?.reply(msg)}
                          onJump={(id) => void focusMessage(id)}
                          onReact={toggleReaction}
                          onTogglePin={togglePin}
                          onStartEdit={(msg) => {
                            if (savingEdit()) return;
                            editingMessageId.set(msg.id);
                            editDraft.set(msg.content.text);
                          }}
                          onSaveEdit={() => void saveEdit()}
                          onCancelEdit={() => {
                            if (savingEdit()) return;
                            editingMessageId.set(null);
                            editDraft.set('');
                          }}
                          onDelete={deleteMessage}
                          onOpenAgent={openAgent}
                          onOpenLink={openLink}
                          onPreviewImage={previewRoomImage}
                          onOpenAttachment={props.openAttachment}
                          galleryOwner={() => `room:${message().id}`}
                          onUserScroll={() => {}}
                          onStop={!guest ? stopMessage : undefined}
                          isStopping={() => stoppingMessageIds().has(message().id)}
                        />
                      </View>
                    );
                  }}
                </List>

                <If when={platform.idiom !== 'terminal' && roomFind.active()}>
                  <ConversationFindBar
                    active={roomFind.active}
                    focusSeq={roomFind.focusSeq}
                    query={roomFind.query}
                    count={roomFind.count}
                    current={roomFind.current}
                    searching={roomFind.searching}
                    hasMore={roomFind.hasMore}
                    failed={roomFind.failed}
                    onChange={roomFind.setQuery}
                    onStep={roomFind.step}
                    onClose={roomFind.close}
                  />
                </If>

                {/* Floating absolute Latest circular button (never shifts scroll height) */}
                <Presence
                  when={Boolean(after()) || !atEnd() || unseenCount() > 0}
                  class={
                    platform.idiom === 'terminal'
                      ? undefined
                      : `transition-[opacity,transform] duration-${motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`
                  }
                  startingClass={
                    platform.idiom === 'terminal'
                      ? undefined
                      : 'opacity-0 translate-y-[8px] scale-[0.94]'
                  }
                  endingClass={
                    platform.idiom === 'terminal'
                      ? undefined
                      : `opacity-0 translate-y-[6px] scale-[0.94] duration-${motion.overlayExit}`
                  }
                  style={[
                    {
                      position: 'absolute',
                      right: 24,
                      bottom: 14,
                    },
                    {
                      pointerEvents:
                        Boolean(after()) || !atEnd() || unseenCount() > 0 ? 'auto' : 'none',
                    },
                  ]}
                >
                  <Button
                    accessibilityLabel={tr('Latest')}
                    disabled={!(Boolean(after()) || !atEnd() || unseenCount() > 0)}
                    onPress={() => {
                      if (Boolean(after()) || !atEnd() || unseenCount() > 0) void latest();
                    }}
                    style={{
                      minWidth: 34,
                      height: 34,
                      paddingHorizontal: unseenCount() > 0 ? 10 : 0,
                      borderRadius: radius(PILL),
                      backgroundColor: C.floating,
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'center',
                      gap: 4,
                    }}
                    surface="filled"
                    fill={C.floating}
                    focusStyle={quietFocusStyle()}
                  >
                    <Icon
                      name="latest"
                      size={14}
                      color={unseenCount() > 0 ? C.accentText : C.secondary}
                    />
                    <If when={unseenCount() > 0}>
                      <SubtleNumber
                        value={unseenCount()}
                        style={{
                          fontSize: fontSizes.small,
                          fontWeight: fontWeights.medium,
                          color: C.accentText,
                        }}
                      />
                    </If>
                  </Button>
                </Presence>
              </View>

              <MessageSelectionBar controller={batchExport} style={roomComposerColumnStyle} />

              <RoomComposer
                title={props.title}
                guest={guest}
                sessionId={props.sessionId}
                avatarId={avatarId}
                workspacePath={props.workspacePath}
                activeStageContext={props.activeStageContext}
                members={members}
                defaultResponder={defaultResponder}
                onSetDefaultResponder={guest ? undefined : setDefaultResponder}
                waitingMembers={waitingMembers}
                promptHistory={promptHistory}
                streamError={() =>
                  ready() &&
                  !appUpdater.isInstalling() &&
                  !(streamBroken() && messages().length > 0)
                    ? error()
                    : ''
                }
                retryStream={() => {
                  if (streamBroken()) {
                    void start(true);
                  } else {
                    error.set('');
                    void refresh().catch((reason) => {
                      if (alive) error.set(reasonText(reason));
                    });
                  }
                }}
                name={name}
                resolveNames={props.resolveNames}
                message={(id) => map().get(id)}
                searchSessions={props.searchSessions}
                openAgent={openAgent}
                posted={async () => {
                  await refresh();
                }}
                sending={(message) => {
                  if (message && visit().phase !== 'away') {
                    tickets++;
                    pendingBoundary = null;
                    visit.set({ phase: 'reading', readSeq: null });
                  }
                  sending.set(
                    message ? { message, after: sending()?.after ?? loadedSequence() } : null,
                  );
                  if (message && after() === null) {
                    cancelRoomRestore();
                    cancelRoomScrollSave();
                    lastMeasuredPosition = null;
                    clearSessionReadingPosition(props.sessionId);
                    // Following the row's layout keeps it in view even when the user was a little above the end.
                    atEnd.set(true);
                    list?.scrollToEnd({ animated: !reduceMotion() });
                  }
                }}
                preview={(image) => viewer.set(image)}
                openAttachment={props.openAttachment}
                attach={(handle) => {
                  composer = handle;
                  props.attach(
                    handle
                      ? {
                          ...handle,
                          async flush() {
                            await persistRoomScrollPosition();
                            await handle.flush();
                          },
                          flushBackground() {
                            void persistRoomScrollPosition();
                            handle.flushBackground();
                          },
                          flushForLeave() {
                            void persistRoomScrollPosition();
                            return handle.flushForLeave();
                          },
                        }
                      : null,
                  );
                }}
              />
            </View>

            <If when={platform.idiom !== 'terminal'}>
              <View
                ref={(node) => {
                  inspectorSlot = node;
                }}
                disabled={!showInspector()}
                accessibilityElementsHidden={!showInspector()}
                style={[
                  {
                    position: 'relative',
                    width: showInspector() ? ROOM_INSPECTOR_WIDTH : 0,
                    flexShrink: 0,
                    minHeight: 0,
                    overflow: 'hidden',
                  },
                  { pointerEvents: showInspector() ? 'auto' : 'none' },
                ]}
              >
                <Presence
                  when={showInspector()}
                  class={roomInspectorMotion.class}
                  startingClass={
                    inspectorEntryAnimated() ? roomInspectorMotion.startingClass : undefined
                  }
                  endingClass={roomInspectorMotion.endingClass}
                  style={[
                    {
                      position: 'absolute',
                      top: 0,
                      bottom: 0,
                      left: 0,
                      width: ROOM_INSPECTOR_WIDTH,
                      flexDirection: 'row',
                    },
                    { pointerEvents: showInspector() ? 'auto' : 'none' },
                  ]}
                >
                  <RoomInspectorPane
                    guest={Boolean(guest)}
                    hostName={guest?.hostName}
                    link={guest ? guestLink : undefined}
                    reconnecting={() =>
                      Boolean(guest) && (streamBroken() || (connecting() && !guestLink()))
                    }
                    tab={inspectorTab}
                    onSelectTab={(next) => inspectorTab.set(next)}
                    sessionId={props.sessionId}
                    host={props.host}
                    members={members}
                    pinned={pinnedMessages}
                    inspecting={inspectedMemberId}
                    name={name}
                    onOpenAgent={toggleAgent}
                    onOpenMembers={() => membersOpen.set(true)}
                    onJump={(id) => void focusMessage(id)}
                    onUnpin={(id) => togglePin(id, false)}
                    scheduled={canManageSchedules() ? roomSchedules.tasks : undefined}
                    scheduledCount={canManageSchedules() ? roomScheduleCount : undefined}
                    scheduledLoading={roomSchedules.loading}
                    scheduledError={roomSchedules.error}
                    onRetrySchedules={roomSchedules.retry}
                    onNewSchedule={() => openScheduleEditor(null)}
                    onEditSchedule={(taskId) => openScheduleEditor(taskId)}
                  />
                </Presence>
              </View>
            </If>
          </View>

          <RoomSpacesModal
            open={() => props.visible() && spacesOpen()}
            onClose={() => spacesOpen.set(false)}
            host={props.host}
            guest={Boolean(guest)}
            layout={roomLayout}
            installed={detailInstalledSpaces}
            installedError={installedError}
            escapedFromSpace={escapedFromPlugin}
            onReturnToSpace={() => localEscapedToChat.set(false)}
            chatDrawerOpen={chatDrawerOpen}
            onToggleChatDrawer={() => chatDrawerOpen.set(!chatDrawerOpen())}
            onUpdateLayout={updateRoomLayout}
            onRefreshInstalled={refreshDetailInstalledSpaces}
          />

          <RoomSchedulesDialog
            open={() => props.visible() && schedulesDialog()}
            host={props.host}
            tasks={roomSchedules.tasks}
            loading={roomSchedules.loading}
            error={roomSchedules.error}
            onRetry={roomSchedules.retry}
            onNew={() => openScheduleEditor(null)}
            onEdit={(taskId) => openScheduleEditor(taskId)}
            onClose={() => schedulesDialog.set(false)}
          />

          <If when={props.visible() && Boolean(scheduleEditor())}>
            <RoomScheduleEditorModal
              open={() => Boolean(props.visible() && scheduleEditor())}
              host={props.host}
              sessionId={props.sessionId}
              roomTitle={() => props.title?.() ?? ''}
              members={members}
              name={name}
              taskId={() => scheduleEditor()?.taskId ?? null}
              onClose={() => scheduleEditor.set(null)}
              onSaved={() => scheduleEditor.set(null)}
            />
          </If>

          <If when={props.visible() && membersOpen()}>
            <RoomMembersModal
              guest={Boolean(guest)}
              guestMode={guest?.mode}
              guestLocalSessionId={props.guestLocalSessionId}
              guestReadOnly={guest ? () => streamBroken() : undefined}
              onGuestChanged={props.onGuestUnavailable}
              membershipId={guest?.membershipId}
              hostName={guest?.hostName}
              link={guest ? guestLink : undefined}
              localOwner={props.localOwner}
              sessionId={props.sessionId}
              workspacePath={props.workspacePath?.()}
              host={props.host}
              directory={props.directory}
              ownerDisplayName={ownerDisplayName}
              name={name}
              ownerAvatarId={ownerAvatarId}
              members={members}
              defaultResponder={defaultResponder}
              onSetDefaultResponder={guest ? undefined : setDefaultResponder}
              searchSessions={props.searchSessions}
              onOpenAgent={openAgent}
              onChanged={loadState}
              onClose={() => membersOpen.set(false)}
            />
          </If>

          <ModalDialog
            open={props.visible() && editingTopic()}
            size="form"
            onCancel={() => editingTopic.set(false)}
          >
            <DialogHeader title={tr('Edit room topic')} />
            <Input
              autoFocus={!isTouchIdiom()}
              accessibilityLabel={tr('Room topic')}
              placeholder={tr('Room topic (optional)')}
              value={topicDraft()}
              onChange={({ value }) => topicDraft.set(value)}
              onSubmit={() => void saveTopic()}
              style={{
                ...inputTextStyle,
                color: C.text,
                backgroundColor: C.raised,
                borderWidth: lineWidth(),
                borderColor: C.line,
                borderRadius: inputBorderRadius(),
                padding: 10,
              }}
              focusStyle={{ borderColor: C.accent }}
            />
            <DialogFooter>
              <ActionButton
                label={tr('Cancel')}
                tone="quiet"
                onPress={() => editingTopic.set(false)}
              />
              <ActionButton label={tr('Save')} tone="primary" onPress={() => void saveTopic()} />
            </DialogFooter>
          </ModalDialog>

          <If when={props.visible() && bodyGallery.viewing() !== null}>
            <ImageViewer
              images={bodyGallery.images}
              start={bodyGallery.viewing()!.id}
              close={bodyGallery.close}
            />
          </If>

          <If when={props.visible() && viewer()}>
            <ImageViewer
              images={[{ ...viewer()!, title: tr('Message attachments') }]}
              close={() => {
                const original = viewer();
                viewer.set(null);
                original?.restoreFocus?.();
              }}
            />
          </If>
        </View>
      </RoomSeats.Provider>
    </BodyImageGalleryProvider>
  );
}

function RoomInfo(props: { host: Host; room: RoomRow; close(): void }) {
  const room = props.room;
  const state = signal<Output<'agent', 'roomState'> | null>(null);
  const members = computed(() =>
    state()
      ?.members.filter((member) => !member.unavailable && !member.archived)
      .map((member) =>
        member.sessionId === 'human'
          ? roomOwnerLabel(member.title, tr('Room owner'))
          : member.title,
      )
      .join(' · '),
  );
  const error = signal('');
  const mutedBusy = signal(false);
  const muted = () => state()?.muted ?? ('muted' in room ? room.muted === true : false);
  const load = async () => {
    error.set('');
    try {
      state.set(await props.host.query('agent', 'roomState', { sessionId: roomId(room) }));
    } catch (reason) {
      error.set(reasonText(reason));
    }
  };
  const toggleMuted = async () => {
    if (mutedBusy() || !state()) return;
    mutedBusy.set(true);
    error.set('');
    try {
      const next = await setRoomMuted(props.host, roomId(room), !muted());
      const current = state();
      if (current) state.set({ ...current, muted: next });
    } catch (reason) {
      error.set(reasonText(reason));
    } finally {
      mutedBusy.set(false);
    }
  };
  void load();
  return (
    <ModalDialog
      size="form"
      accessibilityLabel={tr('Room info')}
      dismissOnBackdrop
      onCancel={props.close}
    >
      <DialogHeader
        title={room.title}
        wrapTitle
        detail={
          'hostName' in room ? tr('Hosted by {name}', { name: room.hostName }) : room.workspace.path
        }
      />
      <If when={error()}>
        <InlineCallout
          tone="danger"
          message={error()}
          action={{ label: tr('Retry'), onPress: () => void load() }}
        />
      </If>
      <If when={!error() && !state()}>
        <LoadingIndicator />
      </If>
      <If when={state()?.topic}>
        <Text style={{ ...bodyTextStyle, color: C.text, numberOfLines: 4 }}>{state()?.topic}</Text>
      </If>
      <If when={!('membershipId' in room) && Boolean(state())}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <Text style={{ ...bodyTextStyle, color: C.text }}>{tr('Mute notifications')}</Text>
          <SettingsSwitchControl
            accessibilityLabel={tr('Mute notifications')}
            checked={muted()}
            disabled={mutedBusy()}
            onChange={() => void toggleMuted()}
          />
        </View>
      </If>
      <If when={members()}>
        <View style={{ gap: 4 }}>
          <Text style={sectionHeaderTextStyle()}>{tr('Room members')}</Text>
          <Text style={{ ...bodyTextStyle, color: C.text, numberOfLines: 4 }}>{members()}</Text>
        </View>
      </If>
      <DialogFooter>
        <ActionButton tone="quiet" label={tr('Close')} onPress={props.close} />
      </DialogFooter>
    </ModalDialog>
  );
}

function RoomMenuItem(props: { label: string; hint?: string; danger?: boolean; select(): void }) {
  return (
    <MenuItem
      accessibilityLabel={props.label}
      onSelect={props.select}
      style={{ ...menuRowStyle(), minWidth: 160 }}
      hoverStyle={menuRowHoverStyle()}
      focusStyle={menuRowHoverStyle()}
    >
      <Text style={{ ...captionTextStyle, color: props.danger ? C.danger : C.text }}>
        {props.label}
      </Text>
      <If when={props.hint}>
        <View style={{ flex: 1 }} />
        <Text style={{ ...menuDetailTextStyle, color: C.muted }}>{props.hint}</Text>
      </If>
    </MenuItem>
  );
}
