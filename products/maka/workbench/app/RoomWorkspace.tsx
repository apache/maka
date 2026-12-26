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
  platform,
  Storage,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type InputRef,
  type JSX,
  type ScrollRef,
  type ViewRef,
} from 'nsh';
import { Checkbox, Menu, MenuItem, Presence, TextView } from 'nsh/base';
import { ConversationFindBar } from './ConversationFindBar';
import { createConversationFindController } from './conversationFindController';
import {
  findQueryRanges,
  type RemoteFindMatch,
  type SearchableSegment,
} from './conversationFindCore';
import { withRoomInvitations } from './RoomInviteCard';
import { roomInlineSegments } from './roomMessage';
import { markdownExtensions } from './SpecView';
import { splitSpecMarkdown } from './spec/session.ts';
import { host as nativeHost } from 'maka/host';
import { ChoiceIndicator } from './ChoiceIndicator';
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
  captureRoomReadingPosition,
  clearSessionReadingPosition,
  computeRoomRestoreScrollY,
  isMissingHistoryAnchorError,
  isTransientHistoryReadError,
  loadRoomReadingPosition,
  peekRoomReadingPosition,
  saveSessionReadingPosition,
  type RoomReadingPosition,
} from './sessionScrollPosition';
import { dedupePromptHistory } from './promptHistory';
import { HostProvider, searchSessions, type Host, type Output } from './host';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { Icon } from './Icon';
import { toast } from './toastStore';
import { SidebarUpdateButton } from './SidebarUpdateButton';
import { WhatsNewSidebarCard } from './WhatsNew';
import { tr } from './locale';
import { isObservationCancelled } from './text';
import {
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
  menuRowHoverStyle,
  menuRowStyle,
  motion,
  PILL,
  quietFocusStyle,
  radius,
  SearchClearButton,
  sectionHeaderTextStyle,
  sidebarLabelStyle,
  sidebarSelectedRowStyle,
  sidebarSelectedUsesSheet,
  stateLayer,
  SubtleNumber,
  textTooltip,
  type BrowserHeader,
  fontWeights,
  fontSizes,
} from './ui';
import { CONTROL_RADIUS } from './sideCardLayout';
import {
  PANEL_INSET,
  sidebarIconSize,
  sidebarRowHeight,
  TITLE_BAR_HEIGHT,
  windowDrag,
} from './chrome';
import { WorkspacePicker } from './WorkspacePicker';
import { ContextMenu, Input, inlineSidebarTitle, sidebarTopInset } from './Workbench';
import { ModalDialog, DialogHeader, DialogFooter, hasOpenModalSurface } from './ModalDialog';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { sessionIdFromLink } from './skillTokenText';
import { ImageViewer } from './ImageViewer';
import type { AttachmentFilePreview } from './Attachments';
import type { ImagePreview } from './ImageThumbnail';
import {
  RoomComposer,
  type RoomComposerHandle,
  type RoomComposerPromptAction,
} from './RoomComposer';
import { RoomAvatar } from './RoomAvatar';
import { RoomMessageRow } from './RoomMessageRow';
import { exportMessageFromRoomMessage } from './messageExport';
import {
  countSelectedExportables,
  isRoomMessageExportable,
  selectOrderedExportables,
} from './messageExportSelectionCore';
import { createMessageBatchExportController, MessageSelectionBar } from './MessageSelectionBar';
import { currentTimeZone, useLocalDayClock } from './localDayClock';
import { dayLabel } from './TimelineDividers';
import { resolveRoomVisit, roomOpenTarget, type RoomVisitMessage } from './timelineMarksCore';
import {
  RoomEmptySeating,
  RoomHeaderControls,
  RoomInspectorPane,
  RoomMembersModal,
  RoomWorkingFooter,
} from './RoomPanels';

import { CreateRoomSpaceSelector, RoomSpacesModal, RoomSpaceStage } from './RoomSpacePicker';
import {
  CHAT_PACKAGE,
  buildInitialRoomLayout,
  defaultChatLayout,
  hasChatSpace,
  loadInstalledRoomSpaces,
  normalizeRoomLayout,
  primarySpaceBinding,
  switchPrimarySpace,
  type InstalledRoomSpaceOption,
  type RoomLayout,
} from './roomSpacesCore';
import {
  roomDayKey,
  applyRoomWatchUpdate,
  resolveRoomTimelineInitialSurface,
  createSerialQueue,
  isSameDayGroupContinuation,
  formatGuestMemberLabel,
  roomAuthorSession,
  guestMember,
  isOwnRoomMessage,
  roomMemberId,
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

const SENDING_PLACEHOLDER: AgentRoomMessage = {
  id: 'sending',
  sequence: 0,
  at: 0,
  author: { kind: 'human' },
  content: { text: '', attachments: [] },
  mentions: [],
  deliveries: [],
};

export function createRoomPeople(host: Pick<Host, 'query'>, directory?: RoomDirectory) {
  const known = signal(new Map<string, AgentSession>());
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
    participants,
    remember,
    rememberParticipants,
    name: (id: string) => {
      const remote = qualifiedRoomSession(id);
      if (remote) {
        const p = participants().get(id);
        const title =
          (p ? (p.unavailable ? tr('Deleted session') : p.title) : '') ||
          known().get(id)?.title ||
          tr('Untitled conversation');
        return (
          title + ' · ' + (p?.rootName || roomRootLabel(directory?.roots() ?? [], remote.rootId))
        );
      }
      const p = participants().get(id);
      if (p) return p.unavailable ? tr('Deleted session') : p.title;
      return known().get(id)?.title ?? (unavailableIds.has(id) ? tr('Deleted session') : id);
    },
    async resolveNames(ids: string[]) {
      const missing = [...new Set(ids)].flatMap<{ id: string; sessionId: string; rootId?: string }>(
        (id) => {
          if (known().has(id) || unavailableIds.has(id) || guestMember(id)) return [];
          const remote = qualifiedRoomSession(id);
          if (!remote) return participants().has(id) ? [] : [{ id, sessionId: id }];
          if (
            resolvingRemote.has(id) ||
            !directory
              ?.roots()
              .some(
                (root) =>
                  root.rootId === remote.rootId &&
                  root.connected &&
                  root.endpoints.includes('agent'),
              )
          )
            return [];
          resolvingRemote.add(id);
          return [{ id, ...remote }];
        },
      );
      if (missing.length === 0) return;
      const settled = await Promise.allSettled(
        missing.map(async ({ sessionId, rootId }) =>
          rootId
            ? directory!.observeSession(rootId, sessionId)
            : (await host.query('agent', 'observe', { sessionId })).session,
        ),
      );
      if (!alive) return;
      const next = new Map(known());
      for (let i = 0; i < settled.length; i++) {
        const result = settled[i]!;
        const { id, rootId } = missing[i]!;
        if (rootId) resolvingRemote.delete(id);
        if (result.status === 'fulfilled') next.set(id, result.value);
        else if (!rootId) unavailableIds.add(id);
      }
      known.set(next);
    },
    async searchSessions(query: string) {
      const [rooms, conversations] = await Promise.all([
        searchSessions(host, 'room', query),
        searchSessions(host, 'agent', query),
      ]);
      const found = [...rooms, ...conversations].filter((session) => !session.incognito);
      remember(found);
      return found;
    },
  };
}

/** Mini overlapping avatar stack for a Room row in the left sidebar. */
function SidebarRoomGlyph(props: {
  sessionId?: string;
  members: readonly AgentRoomMember[];
  pinned: boolean;
}) {
  const active = () => props.members.filter((m) => !m.unavailable).slice(0, 3);
  return (
    <If
      when={active().length > 0}
      else={
        <Icon
          name={props.pinned ? 'pin' : 'rooms'}
          size={14}
          color={props.pinned ? C.accentText : C.muted}
        />
      }
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', minWidth: 16 }}>
        <Each of={active()} key={roomMemberId}>
          {(member, idx) => (
            <View style={{ marginLeft: idx() === 0 ? 0 : -5 }}>
              <RoomAvatar
                id={() => roomMemberId(member())}
                name={() => member().title}
                size={14}
                fontSize={8}
                borderWidth={lineWidth()}
                borderColor={C.chrome}
                sessionId={props.sessionId}
                avatarId={() => member().avatarId}
              />
            </View>
          )}
        </Each>
        <If when={props.pinned}>
          <View style={{ marginLeft: 3 }}>
            <Icon name="pin" size={10} color={C.accentText} />
          </View>
        </If>
      </View>
    </If>
  );
}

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
  inspecting?(): string | null;
  closeNavigation(): void;
  openAgent(id: string): void;
  openSettings(): void;
  openLink(sessionId: string, target: string, restoreFocus: () => boolean): Promise<void>;
  openAttachment?(attachment: AttachmentFilePreview): void;
}) {
  const host = options.host;
  const browser = createBrowsing(host, 'room');
  const showRoomsLoading = delayed(browser.loading, LOADING_DELAY_MS);
  const selected = options.selected;
  const { known, remember, rememberParticipants, name, resolveNames, searchSessions } =
    createRoomPeople(host, options.directory);
  const local = Boolean(host.rootId) && platform.os !== 'web' && host.rootId === nativeHost.rootId;
  const joined = signal(new Map<string, JoinedRoom>());
  const joinedError = signal('');
  const leaving = signal<JoinedRoom | null>(null);
  const archiveTarget = signal<AgentSession | null>(null);
  const archive = signal(false);
  const roomMembersMap = signal(new Map<string, AgentRoomMember[]>());
  const error = signal('');
  const searchQuery = signal('');
  const roomFilter = signal<'all' | 'archived'>('all');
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
  const refreshInstalledSpaces = async () => {
    try {
      const spaces = await loadInstalledRoomSpaces(host);
      if (alive) installedRoomSpaces.set(spaces);
    } catch {
      // Keep previous list if host is reconnecting.
    }
  };
  const renaming = signal<AgentSession | null>(null);
  let renameInput: InputRef | undefined;
  let createInput: InputRef | undefined;
  const renameTitle = signal('');
  const removing = signal<AgentSession | null>(null);
  let composer: RoomComposerHandle | null = null;
  let openRoomFindHandler: (() => boolean) | null = null;
  let alive = true;
  let navigation = 0;
  // Kept mounted while hidden; its dialogs are windows of their own that display: none does not hide.
  const shown = () => options.active() && options.visible();

  const recordRoomMembers = (roomId: string, items: readonly AgentRoomMember[]) => {
    if (!alive) return;
    rememberParticipants(items);
    const next = new Map(roomMembersMap());
    next.set(roomId, [...items]);
    roomMembersMap.set(next);
  };

  effect(() => {
    const sessions = browser.sessions();
    untracked(() => remember(sessions));
  });
  effect(() => {
    browser.setFilter(roomFilter());
  });
  cleanup(() => {
    alive = false;
    navigation++;
  });

  let joinedRevision = 0;
  let wasActive = false;
  const refreshJoined = async () => {
    const revision = ++joinedRevision;
    const { rooms } = await host.query('agent', 'joinedRooms', {});
    if (!alive || revision !== joinedRevision) return;
    const next = new Map(rooms.map((room) => [room.sessionId, room]));
    const id = selected();
    if (id && qualifiedRoomSession(id) && !next.has(id)) options.selectRoom(null);
    joined.set(next);
    joinedError.set('');
  };
  const loadJoined = () => {
    void refreshJoined().catch((reason) => {
      if (alive) joinedError.set(reasonText(reason));
    });
  };
  effect(() => {
    const active = options.active();
    const entering = active && !wasActive;
    wasActive = active;
    if (!active) return;
    const id = selected();
    if (id && qualifiedRoomSession(id)) {
      roomFilter.set('all');
      if (!untracked(joined).has(id)) return loadJoined();
    }
    if (entering) loadJoined();
  });

  const title = () => {
    const id = selected();
    return (id ? (joined().get(id)?.title ?? known().get(id)?.title) : undefined) ?? tr('Rooms');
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
      await composer?.flush();
      if (id && qualifiedRoomSession(id)) {
        if (!joined().has(id)) await refreshJoined();
        if (!joined().has(id)) return false;
      } else if (id && !known().has(id)) await resolveNames([id]);
      if (!alive || generation !== navigation) return false;
      const origin = selected();
      if (origin && origin !== id && (!(await canLeave(origin)) || generation !== navigation))
        return false;
      if (!options.selectRoom(id)) return false;
      error.set('');
      options.closeNavigation();
      return true;
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
      return false;
    }
  };

  const newRoom = () => {
    options.closeNavigation();
    error.set('');
    createTitle.set('');
    createTopic.set('');
    createSpace.set(null);
    createIncludeChat.set(true);
    void refreshInstalledSpaces();
    const currentAgent = options.agentSession();
    const currentRoom = selected() ? known().get(selected()!) : undefined;
    if (currentRoom) {
      createWorkspace.set({ kind: 'session', sessionId: currentRoom.id });
      createWorkspaceLabel.set(workspaceTailName(currentRoom.workspace.path));
    } else if (currentAgent) {
      createWorkspace.set({ kind: 'session', sessionId: currentAgent });
      createWorkspaceLabel.set(
        known().get(currentAgent)?.workspace.path
          ? workspaceTailName(known().get(currentAgent)!.workspace.path)
          : '',
      );
      if (!known().has(currentAgent)) {
        void host
          .query('agent', 'observe', { sessionId: currentAgent })
          .then(({ session }) => {
            if (alive && creating()) {
              remember([session]);
              if (!createWorkspaceLabel())
                createWorkspaceLabel.set(workspaceTailName(session.workspace.path));
            }
          })
          .catch(() => {});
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
          await host.control('roomManage', {
            sessionId: result.session.id,
            action: { kind: 'set_topic', topic },
          });
        } catch {
          // Topic can still be edited in Room actions if setting it fails.
        }
      }
      remember([result.session]);
      batch(() => {
        creating.set(false);
        choosingWorkspace.set(false);
      });
      await open(result.session.id);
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
      if (alive) error.set(reasonText(reason));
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
  };

  const changeRoomArchive = async (session: AgentSession, action: 'archive' | 'restore') => {
    if (createBusy()) return;
    createBusy.set(true);
    error.set('');
    try {
      if (action === 'archive' && selected() === session.id && !(await canLeave(session.id)))
        return;
      await archiveSession(session, action);
      if (
        alive &&
        action === 'archive' &&
        selected() === session.id &&
        (await canLeave(session.id))
      )
        options.selectRoom(null);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const remove = async () => {
    const session = removing();
    if (!session || createBusy()) return;
    createBusy.set(true);
    error.set('');
    try {
      if (selected() === session.id && !(await canLeave(session.id))) return;
      const result = roomResult<AgentSessionChanged>(
        (
          await host.control('changeSession', {
            sessionId: session.id,
            expectedRevision: session.revision,
            action: 'remove',
          })
        ).reply,
      );
      if (result.kind !== 'removed') throw new Error(result.kind);
      if (alive && selected() === session.id) options.selectRoom(null);
      clearSessionReadingPosition(session.id);
      const sessions = new Map(known());
      sessions.delete(session.id);
      known.set(sessions);
      removing.set(null);
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const askLeave = async (room: JoinedRoom) => {
    options.closeNavigation();
    error.set('');
    archive.set(false);
    archiveTarget.set(null);
    leaving.set(room);
    const id = room.localSessionId;
    if (!id) return;
    try {
      const [{ session }, { isBot }] = await Promise.all([
        host.query('agent', 'observe', { sessionId: id }),
        host.query('agent', 'botOutbox', { sessionId: id, limit: 0 }),
      ]);
      if (alive && leaving() === room && !isBot && !session.archived) archiveTarget.set(session);
    } catch (reason) {
      if (alive && leaving() === room) error.set(reasonText(reason));
    }
  };

  const leave = async () => {
    const room = leaving();
    if (!room || createBusy()) return;
    const { sessionId, membershipId } = room;
    const target = archive() ? archiveTarget() : null;
    createBusy.set(true);
    error.set('');
    try {
      if (selected() === sessionId) await composer?.flush();
      roomResult((await host.control('leaveRoom', { sessionId })).reply);
      joinedRevision++;
      if (alive && selected() === sessionId) options.selectRoom(null);
      const remaining = new Map(joined());
      remaining.delete(sessionId);
      joined.set(remaining);
      leaving.set(null);
      clearSessionReadingPosition(sessionId);
      await Promise.all([
        Storage.removeItem('maka.room.read.' + membershipId),
        Storage.removeItem('maka.room.draft.' + membershipId),
        target && archiveSession(target),
      ]);
    } catch (reason) {
      if (leaving()) error.set(reasonText(reason));
      else toast.show({ tone: 'danger', message: reasonText(reason) });
    } finally {
      if (alive) createBusy.set(false);
    }
  };

  const leaveAction = (room: JoinedRoom) => (
    <RoomMenuItem label={tr('Leave room')} danger select={() => void askLeave(room)} />
  );

  const filteredRooms = computed(() => {
    const needle = searchQuery().trim().toLowerCase();
    const list = browser
      .sessions()
      .filter(
        (s) =>
          !needle ||
          s.title.toLowerCase().includes(needle) ||
          s.workspace.path.toLowerCase().includes(needle),
      );
    if (roomFilter() === 'archived') return list;
    const remote = [...joined().values()]
      .filter(
        (room) =>
          !needle ||
          room.title.toLowerCase().includes(needle) ||
          room.hostName.toLowerCase().includes(needle),
      )
      .map((room) => ({ ...room, id: room.sessionId, pinned: false, hasUnread: false }));
    return [...list, ...remote];
  });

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
      <RoomMenuItem
        label={session.archived ? tr('Restore room') : tr('Archive room')}
        select={() => {
          options.closeNavigation();
          void changeRoomArchive(session, session.archived ? 'restore' : 'archive');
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

  let navigationScrollY = 0;
  const navigationView = (modeSwitch: JSX.Element) => {
    const searchHovered = signal(false);
    const searchFocused = signal(false);
    const listDockHeight = signal<number | null>(null);
    const listDockWidth = signal<number | null>(null);
    let searchInput: InputRef | undefined;
    return (
      <HostProvider value={host}>
        <View
          style={{
            flex: 1,
            minHeight: 0,
            backgroundColor: C.chrome,
            padding: platform.idiom === 'terminal' ? 12 : 16,
            paddingTop: sidebarTopInset(),
            paddingBottom: platform.idiom === 'terminal' ? 12 : PANEL_INSET,
            gap: 8,
          }}
        >
          <If when={inlineSidebarTitle()}>
            <View desktop={windowDrag} style={{ height: TITLE_BAR_HEIGHT, flexShrink: 0 }} />
          </If>
          {modeSwitch}
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <View
              onPress={() => searchInput?.focus()}
              focusable={false}
              onMouseEnter={() => searchHovered.set(true)}
              onMouseLeave={() => searchHovered.set(false)}
              onFocusIn={() => searchFocused.set(true)}
              onFocusOut={() => searchFocused.set(false)}
              style={{
                flex: 1,
                minWidth: 0,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 7,
                paddingHorizontal: 8,
                height: sidebarRowHeight(),
                borderRadius: radius(CONTROL_RADIUS),
                borderWidth: 1,
                ...(searchFocused() || searchQuery()
                  ? { borderColor: C.line, backgroundColor: C.sheet }
                  : {
                      borderColor: 'transparent',
                      backgroundColor: searchHovered() ? stateLayer('hover') : stateLayer('quiet'),
                    }),
              }}
            >
              <Icon name="search" size={sidebarIconSize()} color={C.muted} />
              <Input
                ref={(node) => {
                  searchInput = node;
                }}
                accessibilityLabel={tr('Search rooms…')}
                placeholder={tr('Search rooms…')}
                value={searchQuery()}
                onChange={({ value }) => searchQuery.set(value)}
                style={{
                  ...(isTouchIdiom() ? inputTextStyle : { fontSize: fontSizes.secondary }),
                  color: C.text,
                  flex: 1,
                }}
              />
              <SearchClearButton
                compact
                visible={Boolean(searchQuery())}
                label={tr('Cancel')}
                onPress={() => {
                  searchQuery.set('');
                  searchInput?.focus();
                }}
              />
            </View>
            <Menu
              align="end"
              offset={4}
              {...dropdownMotionProps('bottom', 'end')}
              popupStyle={floatingStyle()}
              trigger={
                <Button
                  pressScale="icon"
                  accessibilityLabel={tr('New room')}
                  tooltip={textTooltip(() => tr('New room'))}
                  style={{
                    width: sidebarRowHeight(),
                    height: sidebarRowHeight(),
                    borderRadius: radius(CONTROL_RADIUS),
                    alignItems: 'center',
                    justifyContent: 'center',
                    flexShrink: 0,
                  }}
                  focusStyle={quietFocusStyle()}
                >
                  <Icon name="plus" size={sidebarIconSize()} color={C.secondary} />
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
          <If when={roomFilter() === 'archived'}>
            <Button
              accessibilityLabel={tr('Back to active rooms')}
              onPress={() => roomFilter.set('all')}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                height: sidebarRowHeight(),
                borderRadius: radius(CONTROL_RADIUS),
              }}
              surface="subtle"
              focusStyle={quietFocusStyle()}
            >
              <Icon name="back" size={sidebarIconSize()} color={C.secondary} />
              <Text style={{ color: C.secondary, fontSize: fontSizes.secondary }}>
                {tr('Back to active rooms')}
              </Text>
            </Button>
          </If>
          <View
            style={{ flex: 1, minHeight: 0, gap: 8 }}
            onLayout={({ bounds }) => {
              listDockHeight.set(bounds.size.height);
              listDockWidth.set(bounds.size.width);
            }}
          >
            <Scroll
              contentOffset={navigationScrollY > 0 ? { y: navigationScrollY } : undefined}
              onScroll={({ offset }) => {
                navigationScrollY = offset.y;
              }}
              style={{ flex: 1, minHeight: 0 }}
              contentStyle={{ gap: 2, paddingTop: 2 }}
            >
              <If
                when={
                  !appUpdater.isInstalling() &&
                  Boolean(browser.error()) &&
                  filteredRooms().length > 0
                }
              >
                <InlineCallout
                  surface="chrome"
                  tone="danger"
                  message={browser.error()!}
                  action={{ label: tr('Retry'), onPress: () => void browser.refresh() }}
                  style={{ marginBottom: 4 }}
                />
              </If>
              <If when={Boolean(joinedError())}>
                <InlineCallout
                  surface="chrome"
                  tone="danger"
                  message={joinedError()}
                  action={{ label: tr('Retry'), onPress: loadJoined }}
                />
              </If>
              {(() => {
                const renderRoomItem = (
                  session: () => ReturnType<typeof filteredRooms>[number],
                ) => {
                  const isRemote = () => 'membershipId' in session();
                  const isActive = () => selected() === session().id;
                  const hostSubtitle = () => {
                    const item = session();
                    return 'hostName' in item ? item.hostName : '';
                  };
                  return (
                    <ContextMenu
                      offset={4}
                      margin={8}
                      popupStyle={floatingStyle()}
                      trigger={
                        <Button
                          accessibilityLabel={session().title}
                          selected={isActive()}
                          accessibilityState={{ current: isActive() ? 'page' : undefined }}
                          onPress={() => void open(session().id)}
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 9,
                            paddingHorizontal: 8,
                            paddingVertical: 6,
                            minHeight: isRemote()
                              ? Math.max(42, sidebarRowHeight())
                              : sidebarRowHeight(),
                            borderRadius: radius(CONTROL_RADIUS),
                            backgroundColor: 'transparent',
                            ...(isActive() ? sidebarSelectedRowStyle() : {}),
                          }}
                          hoverStyle={{
                            backgroundColor: isActive()
                              ? platform.idiom === 'terminal'
                                ? C.raised
                                : sidebarSelectedUsesSheet()
                                  ? layered(C.sheet, 'hover')
                                  : stateLayer('selected')
                              : stateLayer('quiet'),
                          }}
                          activeStyle={{
                            backgroundColor:
                              isActive() && sidebarSelectedUsesSheet()
                                ? layered(C.sheet, 'press')
                                : stateLayer('press'),
                          }}
                          focusStyle={quietFocusStyle()}
                        >
                          <View
                            style={{
                              width: 24,
                              height: 24,
                              borderRadius: radius(6),
                              alignItems: 'center',
                              justifyContent: 'center',
                              flexShrink: 0,
                              backgroundColor: C.raised,
                            }}
                          >
                            <If
                              when={isRemote()}
                              else={
                                <SidebarRoomGlyph
                                  sessionId={session().id}
                                  members={roomMembersMap().get(session().id) ?? []}
                                  pinned={session().pinned}
                                />
                              }
                            >
                              <Icon name="globe" size={13} color={C.secondary} />
                            </If>
                          </View>
                          <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                            <Text
                              style={[
                                {
                                  ...sidebarLabelStyle,
                                  fontWeight: isActive() ? fontWeights.medium : fontWeights.regular,
                                  color: isActive() ? C.text : C.secondary,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {session().title}
                            </Text>
                            <If when={Boolean(hostSubtitle())}>
                              <Text
                                style={[
                                  {
                                    fontSize: fontSizes.caption,
                                    color: C.muted,
                                  },
                                  { numberOfLines: 1 },
                                ]}
                              >
                                {hostSubtitle()}
                              </Text>
                            </If>
                          </View>
                          <If when={session().hasUnread && !isActive()}>
                            <View
                              style={{
                                width: 6,
                                height: 6,
                                borderRadius: 3,
                                backgroundColor: C.accent,
                              }}
                            />
                          </If>
                        </Button>
                      }
                    >
                      {(() => {
                        const item = session();
                        return 'membershipId' in item ? leaveAction(item) : roomActions(item);
                      })()}
                    </ContextMenu>
                  );
                };
                const remoteList = computed(() =>
                  filteredRooms().filter((item) => 'membershipId' in item),
                );
                const localList = computed(() =>
                  filteredRooms().filter((item) => !('membershipId' in item)),
                );
                const showGroupHeaders = () =>
                  roomFilter() === 'all' && remoteList().length > 0 && localList().length > 0;
                return (
                  <View style={{ gap: 2 }}>
                    <If when={remoteList().length > 0}>
                      <If when={showGroupHeaders()}>
                        <Text
                          style={{
                            ...sectionHeaderTextStyle(),
                            paddingHorizontal: 8,
                            paddingTop: 4,
                            paddingBottom: 2,
                          }}
                        >
                          {tr('Shared')}
                        </Text>
                      </If>
                      <Each of={remoteList()} key={(session) => session.id}>
                        {(session) => renderRoomItem(session)}
                      </Each>
                    </If>
                    <If when={localList().length > 0}>
                      <If when={showGroupHeaders()}>
                        <Text
                          style={{
                            ...sectionHeaderTextStyle(),
                            paddingHorizontal: 8,
                            paddingTop: 10,
                            paddingBottom: 2,
                          }}
                        >
                          {tr('This computer')}
                        </Text>
                      </If>
                      <Each of={localList()} key={(session) => session.id}>
                        {(session) => renderRoomItem(session)}
                      </Each>
                    </If>
                  </View>
                );
              })()}
              <If when={showRoomsLoading()}>
                <View style={{ padding: 12 }}>
                  <LoadingIndicator />
                </View>
              </If>
              <If when={browser.hasMore()}>
                <Button
                  accessibilityLabel={tr('Show more')}
                  onPress={() => void browser.loadMore()}
                  style={controlStyle()}
                >
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>{tr('Show more')}</Text>
                </Button>
              </If>
              <If
                when={
                  !appUpdater.isInstalling() &&
                  Boolean(browser.error()) &&
                  filteredRooms().length === 0 &&
                  !browser.loading()
                }
              >
                <RegionEmptyError
                  compact
                  surface="chrome"
                  tone="danger"
                  title={browser.error()!}
                  retry={() => void browser.refresh()}
                />
              </If>
            </Scroll>
            <WhatsNewSidebarCard
              eligible={() => options.browser().navigationDocked && options.visible()}
              availableHeight={listDockHeight}
              availableWidth={listDockWidth}
            />
          </View>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <Button
              accessibilityLabel={tr('Settings')}
              onPress={() => {
                options.closeNavigation();
                options.openSettings();
              }}
              style={{
                ...controlStyle(),
                minHeight: sidebarRowHeight(),
                height: sidebarRowHeight(),
                paddingVertical: 0,
                flex: 1,
                flexDirection: 'row',
                justifyContent: 'flex-start',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                borderRadius: radius(CONTROL_RADIUS),
              }}
              surface="subtle"
              focusStyle={quietFocusStyle()}
            >
              <Icon name="settings" size={sidebarIconSize()} color={C.muted} />
              <Text style={{ ...sidebarLabelStyle, color: C.secondary }}>{tr('Settings')}</Text>
            </Button>
            <If when={roomFilter() === 'all'}>
              <Button
                pressScale="icon"
                accessibilityLabel={tr('Archived rooms')}
                tooltip={textTooltip(() => tr('Archived rooms'))}
                onPress={() => roomFilter.set('archived')}
                style={{
                  width: sidebarRowHeight(),
                  height: sidebarRowHeight(),
                  borderRadius: radius(CONTROL_RADIUS),
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexShrink: 0,
                }}
                surface="subtle"
                focusStyle={quietFocusStyle()}
              >
                <Icon name="archive" size={sidebarIconSize()} color={C.muted} />
              </Button>
            </If>
            <SidebarUpdateButton />
          </View>
        </View>
      </HostProvider>
    );
  };

  const selectedRooms = computed(() => {
    const id = selected();
    if (!id) return [];
    const guest = joined().get(id);
    if (!guest && qualifiedRoomSession(id)) return [];
    return [{ id, guest }];
  });

  const content = () => (
    <HostProvider value={host}>
      <View style={{ flex: 1, minHeight: 0 }}>
        <If when={selected() === null}>
          <Header title={title()} browser={options.browser()} commands={() => {}} />
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', gap: 16 }}>
            <Icon name="rooms" size={32} color={C.muted} />
            <Button
              accessibilityLabel={tr('New room')}
              onPress={newRoom}
              style={{ ...controlStyle(), paddingHorizontal: 16, backgroundColor: C.surface }}
              surface="filled"
              fill={C.surface}
            >
              <Text style={{ ...bodyTextStyle, color: C.text }}>{tr('New room')}</Text>
            </Button>
          </View>
        </If>
        {/* Keep RoomTimeline mounted across mode switches so scroll position & loaded pages survive. */}
        <Each of={selectedRooms()} key={({ id, guest }) => guest?.membershipId ?? id}>
          {(room) => {
            const { id, guest } = room();
            return (
              <RoomTimeline
                deploymentRevision={options.deploymentRevision}
                sessionId={id}
                guest={guest}
                guestLocalSessionId={
                  guest ? () => joined().get(id)?.localSessionId ?? undefined : undefined
                }
                onGuestUnavailable={guest ? loadJoined : undefined}
                localOwner={local && !guest}
                host={host}
                visible={shown}
                foreground={options.foreground}
                title={title}
                browser={options.browser}
                inspecting={options.inspecting}
                workspacePath={() => known().get(id)?.workspace.path}
                activeStageContext={guest ? undefined : options.activeStageContext}
                directory={guest ? undefined : options.directory}
                roomMenuItems={(extra) =>
                  guest ? (
                    <>
                      {extra}
                      {leaveAction(guest)}
                    </>
                  ) : known().has(id) ? (
                    roomActions(known().get(id)!, extra)
                  ) : (
                    extra
                  )
                }
                name={name}
                resolveNames={resolveNames}
                rememberParticipants={(items) => recordRoomMembers(id, items)}
                searchSessions={searchSessions}
                openAgent={options.openAgent}
                openLink={(target, restoreFocus) => options.openLink(id, target, restoreFocus)}
                openAttachment={guest ? undefined : options.openAttachment}
                attach={(handle) => {
                  composer = handle;
                }}
                attachFind={(handler) => {
                  openRoomFindHandler = handler;
                  return () => {
                    if (openRoomFindHandler === handler) openRoomFindHandler = null;
                  };
                }}
              />
            );
          }}
        </Each>
      </View>

      <ModalDialog
        open={shown() && creating() && !choosingWorkspace()}
        size="form"
        onOpen={() => createInput?.focus()}
        onCancel={() => {
          if (!createBusy()) creating.set(false);
        }}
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
            onChange={({ value }) => createTitle.set(value)}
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
            onChange={({ value }) => createTopic.set(value)}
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
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Icon name="folder" size={14} color={C.secondary} />
            <Text style={{ ...captionTextStyle, color: C.secondary, flex: 1 }}>
              {createWorkspaceLabel() || tr('Choose workspace')}
            </Text>
            <Button
              accessibilityLabel={tr('Change workspace')}
              onPress={() => choosingWorkspace.set(true)}
              style={controlStyle()}
            >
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
              onSelect={(option) => {
                createSpace.set(option);
                if (option) {
                  createIncludeChat.set(
                    option.defaultCompanionSpaces.length === 0 ||
                      option.defaultCompanionSpaces.includes(CHAT_PACKAGE),
                  );
                }
              }}
              onIncludeChatChange={(next) => createIncludeChat.set(next)}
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
            onPress={() => creating.set(false)}
            disabled={createBusy()}
          />
          <ActionButton
            label={tr('New room')}
            tone="primary"
            onPress={() => void submitCreate()}
            disabled={createBusy() || !createTitle().trim()}
          />
        </DialogFooter>
      </ModalDialog>

      <If when={shown() && creating() && choosingWorkspace()}>
        <WorkspacePicker
          instance={1}
          current={() => creating() && choosingWorkspace()}
          close={() => {
            choosingWorkspace.set(false);
            return true;
          }}
          create={async (workspace) => {
            createWorkspace.set(workspace);
            if ('path' in workspace && typeof workspace.path === 'string') {
              createWorkspaceLabel.set(workspaceTailName(workspace.path));
            }
            choosingWorkspace.set(false);
            if (createTitle().trim()) await create(workspace);
          }}
        />
      </If>

      <ModalDialog
        open={shown() && Boolean(renaming())}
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

      <If when={shown() && leaving()}>
        <ModalDialog
          size="alert"
          role="alertdialog"
          accessibilityLabel={tr('Leave room')}
          onCancel={() => {
            if (!createBusy()) leaving.set(null);
          }}
        >
          <DialogHeader title={tr('Leave “{title}”?', { title: leaving()!.title })} wrapTitle />
          <If when={archiveTarget()}>
            <Checkbox
              accessibilityLabel={tr('Archive conversation')}
              checked={archive()}
              disabled={createBusy()}
              indicator={
                <ChoiceIndicator kind="checkbox" checked={archive()} disabled={createBusy()} />
              }
              onChange={() => archive.set(!archive())}
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}
            >
              <Text style={{ ...bodyTextStyle, flex: 1, color: C.text }}>
                {tr('Archive conversation')} · {archiveTarget()!.title}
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

      <If when={shown() && removing()}>
        <ModalDialog
          size="alert"
          role="alertdialog"
          accessibilityLabel={tr('Delete room')}
          onCancel={() => {
            if (!createBusy()) removing.set(null);
          }}
        >
          <DialogHeader
            title={tr('Delete “{title}” and its messages?', { title: removing()!.title })}
            wrapTitle
          />
          <If when={error()}>
            <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
          </If>
          <DialogFooter>
            <ActionButton
              label={tr('Cancel')}
              tone="quiet"
              autoFocus
              onPress={() => removing.set(null)}
              disabled={createBusy()}
            />
            <ActionButton
              label={tr('Delete')}
              accessibilityLabel={tr('Confirm delete room')}
              tone="danger"
              onPress={() => void remove()}
              disabled={createBusy()}
            />
          </DialogFooter>
        </ModalDialog>
      </If>
    </HostProvider>
  );

  effect(() => {
    const id = selected();
    if (id && !qualifiedRoomSession(id) && !untracked(known).has(id))
      void untracked(() => resolveNames([id])).catch((reason) => {
        if (alive) error.set(reasonText(reason));
      });
  });

  return {
    title,
    open,
    navigation: navigationView,
    content,
    flush: () => composer?.flush() ?? Promise.resolve(),
    deliverPrompt: (action: RoomComposerPromptAction) => composer?.deliverPrompt(action) ?? false,
    openFind: () => openRoomFindHandler?.() ?? false,
    directory: () => (selected() ? known().get(selected()!)?.workspace.path : undefined),
    report: (reason: unknown) => error.set(reasonText(reason)),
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
  name(id: string): string;
  resolveNames(ids: string[]): Promise<void>;
  rememberParticipants?(items: readonly AgentRoomMember[]): void;
  searchSessions(query: string): Promise<AgentSession[]>;
  openAgent(id: string): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  openAttachment?(attachment: AttachmentFilePreview): void;
  attach(handle: RoomComposerHandle | null): void;
  attachFind?(handler: () => boolean): () => void;
}) {
  const guest = props.guest;
  const own = (message: AgentRoomMessage) => isOwnRoomMessage(message, guest?.membershipId);
  const visitMessage = (message: AgentRoomMessage): RoomVisitMessage => ({
    id: message.id,
    sequence: message.sequence,
    own: own(message),
  });

  const openAgent = (id: string) => {
    if (guest || guestMember(id)) {
      if (membersById().has(id)) composer?.mention(id);
      return;
    }
    const remote = qualifiedRoomSession(id);
    if (remote) void props.directory?.openAgent(remote.rootId, remote.sessionId);
    else props.openAgent(id);
  };
  const openLink = async (target: string, restoreFocus: () => boolean) => {
    const sessionId = qualifiedRoomSession(target) ? target : sessionIdFromLink(target);
    if (sessionId) openAgent(sessionId);
    else if (!guest) await props.openLink(target, restoreFocus);
    else if (/^https?:\/\//i.test(target)) await props.host.openBrowser(target);
  };

  const messages = signal<AgentRoomMessage[]>([]);
  const topic = signal('');
  const ownerDisplayName = signal<string | undefined>(undefined);
  const ownerAvatarId = signal<string | undefined>(undefined);
  const members = signal<AgentRoomMember[]>([]);
  const membersById = computed(() => new Map(members().map((m) => [roomMemberId(m), m])));
  const name = (id: string) => {
    const guestLabel = formatGuestMemberLabel(id, membersById(), {
      guest: tr('Guest'),
      guestAgent: tr('Guest agent'),
    });
    if (guestLabel) return guestLabel;
    if (!guest) {
      if (id === 'human') return ownerDisplayName() || tr('You');
      const local = membersById().get(id);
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
    return (membersById().get(id)?.title ?? tr('Deleted session')) + ' · ' + guest.hostName;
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
  const atEnd = signal(peekRoomReadingPosition(props.sessionId) === null);
  const throughSignal = signal(0);
  const viewer = signal<ImagePreview | null>(null);
  const membersOpen = signal(false);
  const inspectorOpen = signal(platform.idiom !== 'terminal' && windowSize().width >= 1100);
  const inspectorTab = signal<'members' | 'pinned' | 'connection'>('members');
  const canDockInspector = () =>
    Boolean(props.browser) &&
    platform.idiom !== 'terminal' &&
    !isTouchIdiom() &&
    !props.inspecting?.() &&
    !props.browser?.().previewDocked &&
    windowSize().width >= 960;
  const showInspector = () => canDockInspector() && !pluginSpaceActive() && inspectorOpen();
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
  let scroll: ScrollRef | null = null;
  let stream: { close(): Promise<void> } | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | undefined;
  let reconnectBackoff = 1000;
  let composer: RoomComposerHandle | null = null;
  const ROOM_CONTENT_PADDING_VERTICAL = 18;
  const ROOM_AT_END_THRESHOLD = 48;
  let contentHeight = 0;
  let scrollY = 0;
  let prependAnchor: { height: number; y: number } | null = null;
  let pendingRestore: RoomReadingPosition | null = null;
  let degradedToTail = false;
  let initialScrollDone = false;
  let scrollSaveTimer: ReturnType<typeof setTimeout> | undefined;
  let lastMarked: string | null = null;
  let viewportHeight = 0;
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
    if (atEnd() && after() === null) scroll?.scrollToEnd({ animated: false });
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
  const persistRoomScrollPosition = () => {
    cancelRoomScrollSave();
    if (!ready() || !initialScrollDone || pendingRestore !== null || degradedToTail) return;
    if (positionUnsettled()) return;
    if (atEnd() && after() === null) {
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    const position = captureRoomReadingPosition(
      messages().map((message) => message.id),
      rowOffsets,
      scrollY,
      ROOM_CONTENT_PADDING_VERTICAL,
      after() === null,
    );
    if (position) saveSessionReadingPosition(props.sessionId, position);
  };
  const scheduleRoomScrollSave = () => {
    if (!ready() || !initialScrollDone || pendingRestore !== null || degradedToTail) return;
    if (positionUnsettled()) return;
    if (atEnd() && after() === null) {
      cancelRoomScrollSave();
      clearSessionReadingPosition(props.sessionId);
      return;
    }
    clearTimeout(scrollSaveTimer);
    scrollSaveTimer = setTimeout(() => {
      scrollSaveTimer = undefined;
      if (alive) persistRoomScrollPosition();
    }, 150);
  };

  const map = () => new Map(messages().map((message) => [message.id, message]));
  const historicalAvatars = signal<Map<string, string>>(new Map());
  const rememberHistoricalAvatars = (list: readonly AgentRoomMember[] | undefined) => {
    if (!list || list.length === 0) return;
    let next: Map<string, string> | null = null;
    const current = historicalAvatars();
    for (const member of list) {
      if (!member.avatarId) continue;
      const key = roomMemberId(member);
      if (current.get(key) === member.avatarId) continue;
      if (!next) next = new Map(current);
      next.set(key, member.avatarId);
    }
    if (next) historicalAvatars.set(next);
  };
  const avatarId = (id: string): string | undefined => {
    if (id === 'human') {
      return ownerAvatarId() ?? membersById().get('human')?.avatarId ?? undefined;
    }
    const member = membersById().get(id);
    if (member) return member.avatarId ?? undefined;
    return historicalAvatars().get(id) ?? undefined;
  };

  const waitingMembers = () =>
    members().filter(
      (m) => !m.unavailable && (m.activity === 'waiting' || (m.pendingInteractions ?? 0) > 0),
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

  const loadRoomLayout = async (): Promise<void> => {
    try {
      const res = roomResult<RoomManageOutput>(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: { kind: 'read_core' },
          })
        ).reply,
      );
      if (!alive || res.kind !== 'core') return;
      const next = normalizeRoomLayout(res.core.layout);
      const prevPrimary = untracked(roomLayout).primary;
      roomLayout.set(next);
      if (next.primary !== prevPrimary) {
        localEscapedToChat.set(false);
      }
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

  const loadState = async (): Promise<void> => {
    const state = await props.host.query('agent', 'roomState', { sessionId: props.sessionId });
    if (!alive) return;
    batch(() => {
      topic.set(state.topic);
      ownerDisplayName.set(state.ownerDisplayName ?? undefined);
      ownerAvatarId.set(state.ownerAvatarId ?? undefined);
      members.set(state.members);
      pinnedMessages.set(state.pinned);
    });
    void loadRoomLayout();
    if (guest) return;
    props.rememberParticipants?.(state.members);
    void props.resolveNames(state.members.filter((member) => member.rootId).map(roomMemberId));
  };

  const refreshState = async (): Promise<boolean> => {
    try {
      await loadState();
      return alive;
    } catch {
      return false;
    }
  };

  const loadedSequence = () => messages().at(-1)?.sequence ?? 0;

  const publish = (
    page: AgentRoomHistoryPage,
    mode: 'replace' | 'append' | 'prepend',
    markLive = false,
  ) => {
    if (!alive) return;
    if (page.participants && page.participants.length > 0) {
      rememberHistoricalAvatars(page.participants);
      if (!guest) props.rememberParticipants?.(page.participants);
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
      if (mode !== 'prepend') after.set(page.after ?? null);
      // Never advance watchState.through on prepend or incomplete middle pages, and never roll it
      // backwards if a newer watch frame arrived while this page read was in flight.
      const tailSeq = next.at(-1)?.sequence ?? 0;
      if (mode === 'replace') {
        watchState.through = Math.max(watchState.through, page.through);
      } else if (mode === 'append' && page.after === null) {
        watchState.through = Math.max(watchState.through, tailSeq);
      }
      throughSignal.set(Math.max(throughSignal(), page.through));
      if (after() === null && tailSeq >= watchState.through) unseenCount.set(0);
      ready.set(true);
    });
    if (guest) return;
    const ids = page.items.flatMap((message) => [
      ...message.mentions,
      ...(roomAuthorSession(message) ? [roomAuthorSession(message)!] : []),
    ]);
    void props.resolveNames(ids).catch(() => {});
  };

  const rowOffsets = new Map<string, number>();
  let pendingScrollId: string | null = null;

  const scrollToMessage = (messageId: string): boolean => {
    const y = rowOffsets.get(messageId);
    if (y === undefined || !scroll) return false;
    pendingScrollId = null;
    scroll.scrollTo({ y: Math.max(0, y - 80), animated: !reduceMotion() });
    return true;
  };

  const tryApplyRestore = (): boolean => {
    if (!pendingRestore || !scroll) return false;
    const rowY = rowOffsets.get(pendingRestore.messageId);
    if (rowY === undefined) return false;
    const targetY = computeRoomRestoreScrollY(
      rowY,
      ROOM_CONTENT_PADDING_VERTICAL,
      pendingRestore.offset,
    );
    scrollY = Math.min(targetY, contentHeight);
    scroll.scrollTo({ y: targetY, animated: false });
    pendingRestore = null;
    initialScrollDone = true;
    return true;
  };

  const handleRowLayout = (messageId: string, y: number) => {
    rowOffsets.set(messageId, y);
    if (pendingScrollId === messageId) {
      scrollToMessage(messageId);
    } else if (pendingRestore?.messageId === messageId && contentHeight > 0) {
      tryApplyRestore();
    }
    const current = visit();
    if (current.phase === 'placing' && current.target === messageId) tryPlace();
  };

  const tryPlace = () => {
    const current = visit();
    if (current.phase !== 'placing' || !scroll) return;
    if (!map().has(current.target)) {
      readHere(current.readSeq);
      return;
    }
    const rowY = rowOffsets.get(current.target);
    if (rowY === undefined) return;
    const target = roomOpenTarget({
      rowY,
      contentHeight,
      viewportHeight,
      padding: ROOM_CONTENT_PADDING_VERTICAL,
      atEndThreshold: ROOM_AT_END_THRESHOLD,
    });
    if (!target) return;
    if (target.kind === 'line') {
      atEnd.set(false);
      scrollY = target.y;
      scroll.scrollTo({ y: target.y, animated: false });
    } else {
      atEnd.set(true);
      scroll.scrollToEnd({ animated: false });
    }
    visit.set({ phase: 'reading', readSeq: current.readSeq });
  };

  // The user scrolling takes over from the automatic placement.
  const stopPlacing = () => {
    const current = visit();
    if (current.phase === 'placing') visit.set({ phase: 'reading', readSeq: current.readSeq });
  };

  // Runs inside `runTimeline` once history is loaded; the initial load calls it after publishing.
  const settleVisitLocked = async () => {
    const pending = pendingBoundary;
    if (!pending || !ready() || !alive || pending.ticket !== tickets) return;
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
          rowOffsets.clear();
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
  const refreshVisibleMetadata = async (upToSequence?: number): Promise<boolean> => {
    const loaded = messages();
    const first = loaded[0];
    const last = loaded.at(-1);
    await loadState();
    if (!alive) return false;
    if (!first || !last) return true;
    const stopSeq = upToSequence ?? last.sequence;
    const updated = new Map<string, AgentRoomMessage>();
    const maxPages = Math.ceil(loaded.length / 48) + 2;
    let position: HistoryPosition = { kind: 'message', messageId: first.id };
    for (let i = 0; i < maxPages && alive; i++) {
      const page = await read(position);
      if (!alive) return false;
      if (page.participants?.length) {
        rememberHistoricalAvatars(page.participants);
        if (!guest) props.rememberParticipants?.(page.participants);
      }
      for (const item of page.items) updated.set(item.id, item);
      const pageLast = page.items.at(-1);
      if (!pageLast || !page.after || pageLast.sequence >= stopSeq) break;
      position = { kind: 'after_message', messageId: pageLast.id };
    }
    if (!alive) return false;
    if (updated.size > 0) {
      messages.set(messages().map((item) => updated.get(item.id) ?? item));
    }
    return true;
  };

  // Runs strictly inside `runTimeline` so paging and watch updates never interleave.
  const refreshLocked = async (
    includeMetadata = false,
    targetThrough?: number,
  ): Promise<boolean> => {
    const current = messages();
    const last = current.at(-1);
    if (after() !== null) {
      if (includeMetadata) return refreshVisibleMetadata();
      await loadState();
      return alive;
    }
    if (!last) {
      publish(await read({ kind: 'tail' }), 'replace', false);
      await loadState();
      return alive && (targetThrough === undefined || loadedSequence() >= targetThrough);
    }
    let cursor = last.id;
    do {
      const page = await read({ kind: 'after_message', messageId: cursor });
      publish(page, 'append', true);
      if (!page.after || !alive) break;
      cursor = page.after;
    } while (alive);
    if (!alive) return false;
    if (includeMetadata) return refreshVisibleMetadata(last.sequence);
    return targetThrough === undefined || loadedSequence() >= targetThrough;
  };

  const refresh = (includeMetadata = false) => runTimeline(() => refreshLocked(includeMetadata));

  const latest = async () => {
    cancelRoomRestore();
    cancelRoomScrollSave();
    clearSessionReadingPosition(props.sessionId);
    try {
      await runTimeline(async () => {
        atEnd.set(true);
        publish(await read({ kind: 'tail' }), 'replace');
        await refreshState();
      });
      if (alive) scroll?.scrollToEnd({ animated: !reduceMotion() });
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
        prependAnchor = { height: contentHeight, y: scrollY };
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
    batch(() => {
      highlightedId.set(messageId);
      highlightTick.set(highlightTick() + 1);
    });
  };

  type RoomRemoteHit = { id: string; sequence: number };
  const roomRemoteHits = signal<readonly RoomRemoteHit[]>([]);
  const roomRemoteSearching = signal(false);
  const roomRemoteHasMore = signal(false);
  let roomRemoteSeq = 0;
  let roomRemoteQuery: string | null = null;
  let roomRemoteCursor: number | null = null;
  let roomRemoteTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    roomRemoteSeq += 1;
    if (roomRemoteTimer !== undefined) {
      clearTimeout(roomRemoteTimer);
      roomRemoteTimer = undefined;
    }
  });

  const focusMessage = async (messageId: string, searchQuery?: string) => {
    cancelRoomRestore();
    try {
      await runTimeline(async () => {
        if (!alive) return;
        if (!map().has(messageId)) {
          atEnd.set(false);
          rowOffsets.clear();
          pendingScrollId = messageId;
          publish(await read({ kind: 'around_message', messageId }), 'replace');
        } else if (!scrollToMessage(messageId)) {
          pendingScrollId = messageId;
        }
      });
      if (alive) {
        flashHighlight(messageId);
        if (searchQuery?.trim()) {
          roomFind.openFind({
            initialQuery: searchQuery.trim(),
            mode: 'terms',
            preferredEntryKey: messageId,
            focusInput: false,
          });
        }
      }
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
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
    roomRemoteSearching.set(true);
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
      });
      return addedUnloaded;
    } catch {
      if (!alive || seq !== roomRemoteSeq) return false;
      batch(() => {
        roomRemoteSearching.set(false);
        roomRemoteHasMore.set(false);
      });
      return false;
    }
  };

  const roomFind = createConversationFindController<string>({
    isAlive: () => alive,
    isSurfaceActive: () => props.visible(),
    isTextViewSegment: (segmentKey) => !segmentKey.startsWith('inline:'),
    collectSegments: (query, mode, terms, plainTextCache) => {
      const segments: SearchableSegment[] = [];
      for (const msg of messages()) {
        if (msg.deletedAt || !msg.content.text) continue;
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
              segments.push({
                entryKey: msg.id,
                segmentKey: `inline:${idx}`,
                ranges,
              });
            }
          });
          continue;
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
            segments.push({
              entryKey: msg.id,
              segmentKey: seg.key,
              ranges,
            });
          }
        }
      }
      return segments;
    },
    remoteMatches: remoteRoomMatches,
    remoteSearching: roomRemoteSearching,
    remoteHasMore: roomRemoteHasMore,
    revealLoaded: (match) => {
      cancelRoomRestore();
      if (!scrollToMessage(match.entryKey)) pendingScrollId = match.entryKey;
    },
    revealRemote: async (messageId) => {
      await focusMessage(messageId);
      return alive ? { entryKey: messageId } : null;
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
      batch(() => {
        roomRemoteHits.set([]);
        roomRemoteSearching.set(false);
        roomRemoteHasMore.set(false);
      });
      if (restoreFocus && alive && focused()) composer?.focus();
    },
  });

  // Search full durable Room history via roomSearch when the timeline has unloaded pages.
  effect(() => {
    const isActive = roomFind.active();
    const trimmed = roomFind.query().trim();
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
      });
      return;
    }
    // Preserve cached roomSearch hits when panning timeline pages for the same query.
    if (roomRemoteQuery === trimmed) return;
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
      });
      return;
    }
    if (roomRemoteTimer !== undefined) {
      clearTimeout(roomRemoteTimer);
      roomRemoteTimer = undefined;
    }
    const seq = ++roomRemoteSeq;
    roomRemoteQuery = trimmed;
    roomRemoteCursor = null;
    untracked(() => {
      roomRemoteHits.set([]);
      roomRemoteSearching.set(true);
      roomRemoteHasMore.set(false);
    });
    roomRemoteTimer = setTimeout(() => {
      roomRemoteTimer = undefined;
      void fetchRoomRemotePages(seq, trimmed, ROOM_FIND_INITIAL_MAX_PAGES);
    }, 140);
  });

  effect(() => {
    if (!props.visible()) {
      untracked(() => roomFind.clearCache());
    }
  });

  const canOpenRoomFind = () =>
    alive &&
    props.visible() &&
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
    try {
      if (stream) {
        await closeStream();
      }
      if (!alive) return;
      // Subscribe and capture the baseline watch revision BEFORE reading history so any edit or
      // retraction committed around the initial read emits a newer revision on this same stream.
      const opened = guest
        ? await props.host.subscribe('agent', 'watchRoom', { sessionId: props.sessionId })
        : await props.host.subscribe('agent', 'watch', {
            sessionId: props.sessionId,
            after: 0,
          });
      if (!alive) {
        await opened.close();
        return;
      }
      stream = opened;
      const first = await opened.next();
      if (!alive) return;
      if (first === null)
        throw immediateRetry
          ? new Error('client subscription cancelled')
          : new Error(tr('Live updates ended.'));
      if ('kind' in first && first.kind !== 'room') throw new Error(tr('Live updates ended.'));
      if (guest) guestLink.set(('link' in first ? first.link : null) ?? null);
      const reconcileWatch = (update: { through: number; revision: number }) =>
        applyRoomWatchUpdate(watchState, update, {
          hasAfterCursor: () => after() !== null,
          loadedThrough: loadedSequence,
          onThrough: (nextThrough) => throughSignal.set(Math.max(throughSignal(), nextThrough)),
          onUnseenDelta: (delta) => unseenCount.set(unseenCount() + delta),
          appendNew: (refreshExisting, targetThrough) =>
            refreshLocked(refreshExisting, targetThrough),
          refreshExisting: () => refreshVisibleMetadata(),
        });
      const initialOk = await runTimeline(async () => {
        if (ready()) {
          return reconcileWatch(first);
        }
        const saved = !initialScrollDone ? await loadRoomReadingPosition(props.sessionId) : null;
        if (!alive) return true;
        if (saved) {
          pendingRestore = saved;
          atEnd.set(false);
        }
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
              page: existingTail ?? (await read({ kind: 'tail' })),
              matched: false,
              definitiveMissing: true,
            };
          } catch (reason) {
            if (isMissingHistoryAnchorError(reason)) {
              return {
                page: existingTail ?? (await read({ kind: 'tail' })),
                matched: false,
                definitiveMissing: true,
              };
            }
            if (!isObservationCancelled(reason) && !isTransientHistoryReadError(reason)) {
              const tailPage = await read({ kind: 'tail' });
              return { page: tailPage, matched: false, definitiveMissing: false };
            }
            throw reason;
          }
        };
        const loadInitialPage = async (): Promise<AgentRoomHistoryPage> => {
          if (!saved) return read({ kind: 'tail' });
          if (saved.nearTail) {
            const tailPage = await read({ kind: 'tail' });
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
        // Knowing the visit's read position before the first layout keeps the tail from flashing.
        const [page] = await Promise.all([loadInitialPage(), loadState(), boundaryReady]);
        if (!alive) return true;
        if (!pendingRestore) initialScrollDone = true;
        batch(() => {
          publish(page, 'replace');
          error.set('');
          streamBroken.set(false);
        });
        watchState.revision = first.revision;
        await settleVisitLocked();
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
            if (update.through === watchState.through && update.revision === watchState.revision) {
              continue;
            }
          }
          const ok = await runTimeline(() => reconcileWatch(update));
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
    persistRoomScrollPosition();
    alive = false;
    if (reconnectTimer) clearTimeout(reconnectTimer);
    rowOffsets.clear();
    pendingScrollId = null;
    reactionBursts.set(new Map());
    rise.stop();
    fade.stop();
    void closeStream();
  });

  let wasVisible = false;
  effect(() => {
    const visible = viewing();
    if (visible !== wasVisible) {
      wasVisible = visible;
      untracked(() => (visible ? beginVisit() : endVisit()));
    }
    const tail = messages().at(-1)?.id;
    if (
      !visible ||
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
      .then(({ reply }) => roomResult<RoomManageOutput>(reply))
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
    messages.set(messages().map((m) => (m.id === messageId ? { ...m, pinned } : m)));
    void props.host
      .control('roomManage', {
        sessionId: props.sessionId,
        action: { kind: pinned ? 'pin' : 'unpin', messageId },
      })
      .then(({ reply }) => {
        roomResult(reply);
        return refreshState();
      })
      .catch((reason) => {
        if (alive) {
          error.set(reasonText(reason));
          void runTimeline(() => refreshVisibleMetadata()).catch(() => {});
        }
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
      editingMessageId.set(null);
      editDraft.set('');
      // Re-read inside the serial queue instead of patching from the RPC snapshot so a late
      // edit receipt can never overwrite a newer concurrent retraction or edit.
      void runTimeline(() => refreshVisibleMetadata()).catch(() => {});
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
        return runTimeline(() => refreshVisibleMetadata());
      })
      .catch((reason) => {
        if (alive) error.set(reasonText(reason));
      });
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
      void refreshState();
    } catch (reason) {
      if (alive) error.set(reasonText(reason));
    }
  };

  const dayLabelOf = (at: number) => dayLabel(at);

  const roomMenuExtras = () => (
    <>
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
              onToggleInspector={
                canDockInspector() && !pluginSpaceActive()
                  ? () => setInspectorOpen(!inspectorOpen())
                  : undefined
              }
              onOpenConnection={
                canDockInspector() && !pluginSpaceActive()
                  ? () => {
                      inspectorTab.set('connection');
                      setInspectorOpen(true);
                    }
                  : undefined
              }
              sessionId={props.sessionId}
              host={props.host}
              members={members}
              pinned={pinnedMessages}
              inspecting={() => props.inspecting?.() ?? null}
              name={name}
              spaceLabel={activeSpaceTitle}
              spacePluginActive={pluginSpaceActive}
              returnToSpaceLabel={() => (escapedFromPlugin() ? primarySpaceTitle() : null)}
              onReturnToSpace={() => localEscapedToChat.set(false)}
              onOpenSpaces={openSpaces}
              onOpenAgent={openAgent}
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
                style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flex: 1, minWidth: 0 }}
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
                  style={[{ ...captionTextStyle, color: C.text, flex: 1 }, { numberOfLines: 1 }]}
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
              onChange={roomFind.setQuery}
              onStep={roomFind.step}
              onClose={roomFind.close}
            />
          </If>
          <View style={{ flex: 1, minHeight: 0, position: 'relative' }}>
            <Scroll
              accessibilityLabel={tr('Room messages')}
              ref={(node) => {
                scroll = node;
              }}
              style={{ flex: 1, minHeight: 0 }}
              onLayout={({ bounds }) => {
                viewportHeight = bounds.size.height;
                tryPlace();
              }}
              onScrollDragStart={() => {
                cancelRoomRestore();
                stopPlacing();
              }}
              onScrollIntent={() => {
                cancelRoomRestore();
                stopPlacing();
              }}
              onScroll={(event) => {
                scrollY = event.offset.y;
                viewportHeight = event.size.height;
                if (pendingRestore === null && !positionUnsettled()) {
                  atEnd.set(
                    event.offset.y >=
                      event.contentSize.height - event.size.height - ROOM_AT_END_THRESHOLD,
                  );
                  scheduleRoomScrollSave();
                }
              }}
              contentStyle={{
                paddingHorizontal: 24,
                paddingVertical: ROOM_CONTENT_PADDING_VERTICAL,
              }}
            >
              <View
                style={{ width: '100%', maxWidth: 912, alignSelf: 'center' }}
                onLayout={({ bounds }) => {
                  contentHeight = bounds.size.height;
                  if (prependAnchor) {
                    scroll?.scrollTo({
                      y: prependAnchor.y + bounds.size.height - prependAnchor.height,
                      animated: false,
                    });
                    prependAnchor = null;
                  } else if (pendingRestore) {
                    tryApplyRestore();
                  } else if (holdTail()) {
                    tryPlace();
                  } else if (atEnd() && after() === null) scroll?.scrollToEnd({ animated: false });
                }}
              >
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

                <If when={initialSurface().kind === 'loading'}>
                  <View style={{ paddingVertical: 40, gap: 18 }}>
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                      <LoadingIndicator size={14} color={C.muted} />
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {guest && streamBroken() ? tr('Reconnecting…') : tr('Connecting…')}
                      </Text>
                    </View>
                    <View style={{ gap: 14, opacity: 0.55 }}>
                      <View style={{ flexDirection: 'row', gap: 10, alignItems: 'flex-start' }}>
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
                      <View style={{ flexDirection: 'row', gap: 10, alignItems: 'flex-start' }}>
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

                <Each of={messages()} key={(message) => message.id}>
                  {(message, index) => {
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
                        isSameDayGroupContinuation(prev(), message()),
                    );
                    return (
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
                        bindSearch={roomFind.bindOwner(message().id)}
                        isEditing={() => editingMessageId() === message().id}
                        isSavingEdit={savingEdit}
                        editDraft={editDraft}
                        setEditDraft={(v) => editDraft.set(v)}
                        inspecting={() => props.inspecting?.() ?? null}
                        repliedMessage={() =>
                          message().replyTo ? map().get(message().replyTo!) : undefined
                        }
                        name={name}
                        burstFor={(emoji) => reactionBursts().get(message().id + ':' + emoji) ?? 0}
                        onBurstDone={(emoji) => clearReactionBurst(message().id, emoji)}
                        onRowLayout={handleRowLayout}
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
                        onPreviewImage={(image) => viewer.set(image)}
                        onOpenAttachment={props.openAttachment}
                        onUserScroll={() => {}}
                      />
                    );
                  }}
                </Each>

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
                      () => sameDayAsPrev() && isSameDayGroupContinuation(prev(), outgoing()),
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
                        onPreviewImage={(image) => viewer.set(image)}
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
            </Scroll>

            <If when={platform.idiom !== 'terminal' && roomFind.active()}>
              <ConversationFindBar
                active={roomFind.active}
                focusSeq={roomFind.focusSeq}
                query={roomFind.query}
                count={roomFind.count}
                current={roomFind.current}
                searching={roomFind.searching}
                hasMore={roomFind.hasMore}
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

          <MessageSelectionBar controller={batchExport} />

          <RoomComposer
            guest={guest}
            sessionId={props.sessionId}
            avatarId={avatarId}
            workspacePath={props.workspacePath}
            activeStageContext={props.activeStageContext}
            members={members}
            waitingMembers={waitingMembers}
            promptHistory={promptHistory}
            streamError={() =>
              ready() && !appUpdater.isInstalling() && !(streamBroken() && messages().length > 0)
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
                clearSessionReadingPosition(props.sessionId);
                // Following the row's layout keeps it in view even when the user was a little above the end.
                atEnd.set(true);
                scroll?.scrollToEnd({ animated: !reduceMotion() });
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
                        persistRoomScrollPosition();
                        await handle.flush();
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
                members={members}
                pinned={pinnedMessages}
                inspecting={() => props.inspecting?.() ?? null}
                name={name}
                onOpenAgent={openAgent}
                onOpenMembers={() => membersOpen.set(true)}
                onJump={(id) => void focusMessage(id)}
                onUnpin={(id) => togglePin(id, false)}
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
          <ActionButton label={tr('Cancel')} tone="quiet" onPress={() => editingTopic.set(false)} />
          <ActionButton label={tr('Save')} tone="primary" onPress={() => void saveTopic()} />
        </DialogFooter>
      </ModalDialog>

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
  );
}

function RoomMenuItem(props: { label: string; danger?: boolean; select(): void }) {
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
    </MenuItem>
  );
}
