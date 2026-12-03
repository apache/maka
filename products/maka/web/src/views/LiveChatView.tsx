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

import type {
  AgentBackendPreference,
  AgentCreated,
  AgentDeliveryPage,
  AgentHistoryChunk,
  AgentHistoryPage,
  AgentInteractionResult,
  AgentInteractionSummary,
  AgentModelChoice,
  AgentObservation,
  AgentProject,
  AgentRoomDeliveryState,
  AgentRoomMember,
  AgentRoomMessage,
  AgentSendResult,
  AgentSession,
  AgentSessionPage,
  AgentWorkspaceSelection,
  Cursor,
  InteractionAnswer,
  InteractionRecord,
} from '@sdk/runtime';
import type { ServiceMethods } from '@sdk/methods';

type RoleSummary = ServiceMethods['agent']['roles']['output']['roles'][number];
import {
  ArrowLeft,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Hash,
  Loader2,
  MessageSquare,
  Plus,
  ShieldAlert,
  Square,
  Users,
  Wrench,
  X,
} from 'lucide-react';
import {
  type FormEvent,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { HeroMark } from '../components/MakaMark';
import { Markdown } from '../components/Markdown';
import { ModalDialog } from '../components/ModalDialog';
import type { MakaServerApi, ServerHostEntry } from '../lib/api';
import { describeApproval, formatInteractionRejection } from '../lib/approval';
import {
  combineHistoryChunks,
  commitRoomOlderPage,
  commitRoomTail,
  computeRoomPrefixAnchors,
  EMPTY_PREVIEW,
  LivePreviewAccumulator,
  type LivePreviewSnapshot,
  type MergedHistoryEntry,
  mergeHistoryChunks,
  mergeRawRoomWindow,
  type RoomWindowState,
  reconcileRoomTail,
  refreshRoomStaleAnchors,
  visibleRoomItems,
} from '../lib/preview';
import {
  buildHostNameMap,
  formatDeliveryTarget,
  formatRoomAuthor,
  formatRoomMemberName,
  formatRoomMentionToken,
  indexRoomMembers,
  roomMemberKey,
} from '../lib/roomFormat';
import { decideReconnectAction, RECONNECT_GRACE_MS } from '../lib/reconnectGrace';
import { HostOfflineError, MakaWebRpcClient, MutationUnsettledError } from '../lib/webRpc';

interface WorkspaceOption {
  key: string;
  label: string;
  selection: AgentWorkspaceSelection;
}

function formatRelative(ms?: number | null): string {
  if (!ms) return '';
  const diff = Math.max(0, Date.now() - ms);
  const mins = Math.floor(diff / 60_000);
  if (mins < 1) return 'now';
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

function backendKey(backend: AgentBackendPreference | null | undefined): string {
  if (!backend) return '';
  if (backend.kind === 'model') {
    return `model:${backend.connectionId}:${backend.modelId}`;
  }
  return `exec:${backend.selection.executor}:${backend.selection.settings.model ?? ''}`;
}

export type SessionSendState = { status: 'sending' } | { status: 'unsettled'; reference: string };

export function LiveChatView(props: {
  api: MakaServerApi;
  host: ServerHostEntry;
  hosts: ServerHostEntry[];
  initialSessionId: string | null;
  onSelectSession: (sessionId: string | null, kind?: 'agent' | 'room') => void;
  onOffline: (
    sessionId: string | null,
    kind?: 'agent' | 'room',
    code?: HostOfflineError['code'],
  ) => void;
  getDraft: (sessionId: string) => string;
  setDraft: (sessionId: string, value: string | ((prev: string) => string)) => void;
  getSendState: (sessionId: string) => SessionSendState | null;
  setSendState: (sessionId: string, value: SessionSendState | null) => void;
  onSwitchComputer?: () => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [rpc, setRpc] = useState<MakaWebRpcClient | null>(null);
  const [connecting, setConnecting] = useState(true);
  const [reconnecting, setReconnecting] = useState(false);
  const [connectNonce, setConnectNonce] = useState(0);
  const [error, setError] = useState('');

  const [sessions, setSessions] = useState<AgentSession[]>([]);
  const [sessionsAfter, setSessionsAfter] = useState<{ cursor: string; revision: string } | null>(
    null,
  );
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(props.initialSessionId);

  const [models, setModels] = useState<AgentModelChoice[]>([]);
  const [workspaces, setWorkspaces] = useState<WorkspaceOption[]>([]);
  const [createOpen, setCreateOpen] = useState(false);

  const selectedRef = useRef<string | null>(selectedId);
  selectedRef.current = selectedId;
  const sessionsRef = useRef<AgentSession[]>(sessions);
  sessionsRef.current = sessions;

  const onOfflineRef = useRef(props.onOffline);
  onOfflineRef.current = props.onOffline;
  const reconnectAttemptRef = useRef(0);
  const reconnectTimerRef = useRef<number | null>(null);
  const graceStartedAtRef = useRef<number | null>(null);
  const graceDeadlineTimerRef = useRef<number | null>(null);
  const activeClientRef = useRef<MakaWebRpcClient | null>(null);
  const hasConnectedRef = useRef(false);
  const connectSeqRef = useRef(0);
  const downgradedRef = useRef(false);

  const currentSessionKind = (): 'agent' | 'room' =>
    sessionsRef.current.find((s) => s.id === selectedRef.current)?.kind === 'room'
      ? 'room'
      : 'agent';

  const clearGraceTimers = useCallback(() => {
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    if (graceDeadlineTimerRef.current !== null) {
      window.clearTimeout(graceDeadlineTimerRef.current);
      graceDeadlineTimerRef.current = null;
    }
    graceStartedAtRef.current = null;
    reconnectAttemptRef.current = 0;
  }, []);

  const downgradeNow = useCallback(
    (code: HostOfflineError['code']) => {
      if (downgradedRef.current) return;
      downgradedRef.current = true;
      connectSeqRef.current += 1;
      clearGraceTimers();
      const current = activeClientRef.current;
      activeClientRef.current = null;
      current?.close();
      setRpc(null);
      setReconnecting(false);
      setConnecting(false);
      onOfflineRef.current(selectedRef.current, currentSessionKind(), code);
    },
    [clearGraceTimers],
  );

  const handleDisconnectRef = useRef<
    (code?: HostOfflineError['code'], sourceClient?: MakaWebRpcClient | null) => void
  >(() => {});
  handleDisconnectRef.current = (
    code: HostOfflineError['code'] = 'disconnected',
    sourceClient?: MakaWebRpcClient | null,
  ) => {
    if (downgradedRef.current) return;
    // Ignore stale errors emitted by an already-replaced RPC client.
    if (sourceClient !== undefined && sourceClient !== activeClientRef.current) {
      return;
    }
    if (code === 'host_revoked' || code === 'host_offline') {
      downgradeNow(code);
      return;
    }
    // Deduplicate concurrent transient errors while a reconnect retry is already scheduled.
    if (reconnectTimerRef.current !== null) return;

    const now = Date.now();
    if (graceStartedAtRef.current === null) {
      graceStartedAtRef.current = now;
      graceDeadlineTimerRef.current = window.setTimeout(() => {
        graceDeadlineTimerRef.current = null;
        downgradeNow('disconnected');
      }, RECONNECT_GRACE_MS);
    }
    const elapsedMs = now - graceStartedAtRef.current;
    const decision = decideReconnectAction(code, reconnectAttemptRef.current, elapsedMs);
    if (decision.kind === 'downgrade') {
      downgradeNow(decision.code);
      return;
    }
    setReconnecting(true);
    const current = activeClientRef.current;
    activeClientRef.current = null;
    current?.close();
    setRpc(null);
    if (decision.kind === 'wait_deadline') {
      return;
    }
    reconnectAttemptRef.current = decision.nextAttempt;
    reconnectTimerRef.current = window.setTimeout(() => {
      reconnectTimerRef.current = null;
      setConnectNonce((n) => n + 1);
    }, decision.delayMs);
  };

  useEffect(() => {
    const onOnline = () => {
      if (downgradedRef.current) return;
      if (graceStartedAtRef.current !== null && activeClientRef.current === null) {
        if (reconnectTimerRef.current !== null) {
          window.clearTimeout(reconnectTimerRef.current);
          reconnectTimerRef.current = null;
        }
        setConnectNonce((n) => n + 1);
      }
    };
    window.addEventListener('online', onOnline);
    return () => {
      window.removeEventListener('online', onOnline);
      clearGraceTimers();
    };
  }, [clearGraceTimers]);

  useEffect(() => {
    setSelectedId(props.initialSessionId);
  }, [props.initialSessionId, props.host.rootId]);

  const handleSelectSession = useCallback(
    (id: string | null, kind?: 'agent' | 'room') => {
      setSelectedId(id);
      props.onSelectSession(id, kind);
    },
    [props.onSelectSession],
  );

  // Connect anchor WebSocket for this online computer, with a fixed-deadline grace window on drops.
  useEffect(() => {
    let active = true;
    const seq = ++connectSeqRef.current;
    let client: MakaWebRpcClient | null = null;
    if (reconnectTimerRef.current !== null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    const inGrace = reconnectAttemptRef.current > 0 || graceStartedAtRef.current !== null;
    setConnecting(!inGrace);
    setReconnecting(inGrace);
    setError('');
    setRpc(null);
    if (!inGrace) {
      setSessions([]);
      setSessionsAfter(null);
    }

    const handleDisconnect = (cause: HostOfflineError) => {
      if (!active || seq !== connectSeqRef.current) return;
      handleDisconnectRef.current(cause.code, client);
    };

    void MakaWebRpcClient.connect(props.api, props.host.rootId, {
      onDisconnect: handleDisconnect,
    })
      .then((connected) => {
        if (!active || seq !== connectSeqRef.current || downgradedRef.current) {
          connected.close();
          return;
        }
        client = connected;
        activeClientRef.current = connected;
        hasConnectedRef.current = true;
        clearGraceTimers();
        setRpc(connected);
        setConnecting(false);
        setReconnecting(false);
      })
      .catch((cause) => {
        if (!active || seq !== connectSeqRef.current || downgradedRef.current) return;
        if (cause instanceof HostOfflineError) {
          handleDisconnectRef.current(cause.code);
          return;
        }
        // Network transport errors during a reconnect grace retry (e.g. fetch TypeError on Wi-Fi switch)
        // stay inside the grace window instead of tearing down LiveSessionPane to a manual Retry screen.
        if (inGrace || hasConnectedRef.current) {
          handleDisconnectRef.current('disconnected');
          return;
        }
        clearGraceTimers();
        setError(cause instanceof Error ? cause.message : String(cause));
        setConnecting(false);
        setReconnecting(false);
      });

    return () => {
      active = false;
      if (activeClientRef.current === client) {
        activeClientRef.current = null;
      }
      client?.close();
    };
  }, [props.api, props.host.rootId, connectNonce, clearGraceTimers]);

  const loadSessions = useCallback(
    async (
      client: MakaWebRpcClient,
      afterCursor: { cursor: string; revision: string } | null = null,
    ) => {
      setLoadingSessions(true);
      try {
        const page = await client.agentQuery('list', {
          kind: null,
          filter: 'all',
          includeArchived: false,
          rootsOnly: true,
          scope: { kind: 'all' },
          titleQuery: '',
          position: afterCursor
            ? { kind: 'after', revision: afterCursor.revision, cursor: afterCursor.cursor }
            : { kind: 'start' },
        });
        const incoming = page.sessions ?? [];
        setSessions((prev) => {
          if (!afterCursor) return incoming;
          const seen = new Set(prev.map((s) => s.id));
          return [...prev, ...incoming.filter((s) => !seen.has(s.id))];
        });
        setSessionsAfter(page.after ? { cursor: page.after, revision: page.revision } : null);
      } catch (cause) {
        if (cause instanceof HostOfflineError) {
          handleDisconnectRef.current(cause.code, client);
          return;
        }
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        setLoadingSessions(false);
      }
    },
    [],
  );

  // Load sessions, available models, and workspaces once connected.
  useEffect(() => {
    if (!rpc) return;
    let active = true;
    void loadSessions(rpc, null);

    void (async () => {
      try {
        const page = await rpc.agentQuery('models', { kind: 'start', query: '' });
        if (active && page.kind === 'ready') {
          setModels(page.choices ?? []);
        }
      } catch {
        // Models are optional for browsing rooms or existing sessions.
      }
    })();

    void (async () => {
      const found: WorkspaceOption[] = [];
      try {
        const projPage = await rpc.agentQuery('projects', { kind: 'list', cursor: null });
        if (projPage.kind === 'projects') {
          for (const p of projPage.projects ?? []) {
            const path = 'path' in p ? (p.path as string | null | undefined) : null;
            if (!p.archived && p.available !== false && path) {
              found.push({
                key: `proj:${p.reference.id}`,
                label: p.name || path,
                selection: { kind: 'project', projectId: p.reference.id, path },
              });
            }
          }
        }
      } catch {
        // Fall through to directory roots.
      }
      try {
        const rootPage = await rpc.agentQuery('directories', { kind: 'roots' });
        if (rootPage.kind === 'roots') {
          for (const r of rootPage.roots ?? []) {
            if (!found.some((item) => 'path' in item.selection && item.selection.path === r.path)) {
              found.push({
                key: `dir:${r.path}`,
                label: r.name || r.path,
                selection: { kind: 'directory', path: r.path },
              });
            }
          }
        }
      } catch {
        // Ignore directory listing failures.
      }
      if (active) setWorkspaces(found);
    })();

    return () => {
      active = false;
    };
  }, [rpc, loadSessions]);

  const activeSession = sessions.find((s) => s.id === selectedId) ?? null;

  if (connecting) {
    return (
      <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
        <header className="flex h-12 shrink-0 items-center justify-between gap-3 px-4 md:px-5">
          <div className="flex min-w-0 items-center gap-2">
            <span className="h-2 w-2 shrink-0 animate-pulse rounded-full bg-warning" />
            <h2 className="truncate text-[14px] font-semibold text-ink">
              {props.host.displayName}
            </h2>
          </div>
          <span className="text-xs text-muted">{props.tr('Connecting…')}</span>
        </header>
        <div className="flex flex-1 items-center justify-center">
          <Loader2 className="h-5 w-5 animate-spin text-muted" />
        </div>
      </div>
    );
  }

  if ((rpc || reconnecting) && selectedId) {
    return (
      <LiveSessionPane
        key={selectedId}
        rpc={rpc}
        reconnecting={reconnecting}
        host={props.host}
        hosts={props.hosts}
        localSessions={sessions}
        sessionId={selectedId}
        sessionHint={activeSession}
        models={models}
        draft={props.getDraft(selectedId)}
        onDraftChange={(next) => props.setDraft(selectedId, next)}
        sendState={props.getSendState(selectedId)}
        onSendStateChange={(next) => props.setSendState(selectedId, next)}
        onBack={() => {
          handleSelectSession(null);
          if (rpc) void loadSessions(rpc, null);
        }}
        onOffline={(code, sourceClient) => handleDisconnectRef.current(code, sourceClient)}
        onSessionUpdated={() => {
          if (rpc) void loadSessions(rpc, null);
        }}
        tr={props.tr}
      />
    );
  }

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      <header className="flex h-12 shrink-0 items-center justify-between gap-3 px-4 md:px-5">
        {props.onSwitchComputer ? (
          <button
            type="button"
            onClick={props.onSwitchComputer}
            className="flex min-w-0 items-center gap-2 rounded-[8px] py-1.5 pr-2 text-left transition-colors hover:bg-card md:pointer-events-none md:py-0 md:pr-0"
          >
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${rpc ? 'bg-success' : reconnecting ? 'animate-pulse bg-warning' : 'bg-muted/60'}`}
            />
            <h2 className="truncate text-[14px] font-semibold text-ink">
              {props.host.displayName}
            </h2>
            <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted md:hidden" />
            {rpc ? (
              <span className="rounded-[6px] bg-card px-1.5 py-0.5 text-[11px] font-medium text-muted">
                {props.tr('Live')}
              </span>
            ) : reconnecting ? (
              <span className="rounded-[6px] bg-card px-1.5 py-0.5 text-[11px] font-medium text-warning">
                {props.tr('Reconnecting…')}
              </span>
            ) : null}
          </button>
        ) : (
          <div className="flex min-w-0 items-center gap-2">
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${rpc ? 'bg-success' : reconnecting ? 'animate-pulse bg-warning' : 'bg-muted/60'}`}
            />
            <h2 className="truncate text-[14px] font-semibold text-ink">
              {props.host.displayName}
            </h2>
            {rpc ? (
              <span className="rounded-[6px] bg-card px-1.5 py-0.5 text-[11px] font-medium text-muted">
                {props.tr('Live')}
              </span>
            ) : reconnecting ? (
              <span className="rounded-[6px] bg-card px-1.5 py-0.5 text-[11px] font-medium text-warning">
                {props.tr('Reconnecting…')}
              </span>
            ) : null}
          </div>
        )}
        <button
          type="button"
          disabled={!rpc}
          onClick={() => setCreateOpen(true)}
          className="inline-flex h-10 items-center gap-1.5 rounded-[8px] bg-action px-3 text-[13px] font-medium text-on-action transition-colors hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-8"
        >
          <Plus className="h-3.5 w-3.5" />
          {props.tr('New')}
        </button>
      </header>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-5 md:py-6">
        <div className="mx-auto w-full max-w-[740px] space-y-4">
          {error && (
            <div
              role="alert"
              className="flex items-center justify-between gap-3 rounded-[10px] bg-card px-3.5 py-2.5 text-[13px] text-danger"
            >
              <span className="min-w-0 break-words">{error}</span>
              {!rpc && (
                <button
                  type="button"
                  onClick={() => {
                    reconnectAttemptRef.current = 0;
                    setConnectNonce((n) => n + 1);
                  }}
                  className="shrink-0 rounded-[8px] bg-card-raised px-2.5 py-1 text-xs font-medium text-ink hover:bg-pressed"
                >
                  {props.tr('Retry')}
                </button>
              )}
            </div>
          )}

          {loadingSessions && sessions.length === 0 ? (
            <div className="flex justify-center py-16">
              <Loader2 className="h-5 w-5 animate-spin text-muted" />
            </div>
          ) : sessions.length === 0 ? (
            <div className="py-16 text-center text-[13px] text-muted">
              {props.tr('No conversations yet.')}
            </div>
          ) : (
            <>
              <div className="divide-y divide-line overflow-hidden rounded-[12px] bg-card">
                {sessions.map((session) => {
                  const isRoom = session.kind === 'room';
                  return (
                    <button
                      key={session.id}
                      type="button"
                      onClick={() => handleSelectSession(session.id, isRoom ? 'room' : 'agent')}
                      className="flex min-h-[52px] w-full items-center justify-between gap-3 px-4 py-3 text-left transition-colors hover:bg-card-raised active:bg-pressed md:min-h-0"
                    >
                      <div className="flex min-w-0 items-center gap-2.5">
                        {isRoom ? (
                          <Hash className="h-4 w-4 shrink-0 text-muted" />
                        ) : (
                          <MessageSquare className="h-4 w-4 shrink-0 text-muted" />
                        )}
                        <div className="min-w-0">
                          <div className="truncate text-[14px] font-medium text-ink">
                            {session.title || session.id}
                          </div>
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-2 text-xs text-muted">
                        {isRoom && (
                          <span className="rounded-[6px] bg-panel px-1.5 py-0.5 text-[11px]">
                            {props.tr('Room')}
                          </span>
                        )}
                        {session.activity === 'working' && (
                          <span className="h-1.5 w-1.5 rounded-full bg-accent" />
                        )}
                        {session.activity === 'waiting' && (
                          <span className="h-1.5 w-1.5 rounded-full bg-warning" />
                        )}
                        <span>{formatRelative(session.updatedAt)}</span>
                      </div>
                    </button>
                  );
                })}
              </div>

              {sessionsAfter && rpc && (
                <div className="flex justify-center pt-1">
                  <button
                    type="button"
                    disabled={loadingSessions}
                    onClick={() => void loadSessions(rpc, sessionsAfter)}
                    className="h-9 rounded-[8px] bg-card px-4 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40"
                  >
                    {loadingSessions ? props.tr('Loading…') : props.tr('Load more')}
                  </button>
                </div>
              )}
            </>
          )}
        </div>
      </div>

      {rpc && (
        <NewConversationDialog
          open={createOpen}
          onOpenChange={setCreateOpen}
          rpc={rpc}
          models={models}
          workspaces={workspaces}
          onCreated={(session) => {
            setCreateOpen(false);
            setSessions((prev) => [session, ...prev.filter((s) => s.id !== session.id)]);
            handleSelectSession(session.id, session.kind === 'room' ? 'room' : 'agent');
          }}
          onOffline={(code) => handleDisconnectRef.current(code, rpc)}
          tr={props.tr}
        />
      )}
    </div>
  );
}

function LiveSessionPane(props: {
  rpc: MakaWebRpcClient | null;
  reconnecting: boolean;
  host: ServerHostEntry;
  hosts: ServerHostEntry[];
  localSessions: AgentSession[];
  sessionId: string;
  sessionHint: AgentSession | null;
  models: AgentModelChoice[];
  draft: string;
  onDraftChange: (value: string | ((prev: string) => string)) => void;
  sendState: SessionSendState | null;
  onSendStateChange: (value: SessionSendState | null) => void;
  onBack: () => void;
  onOffline: (code?: HostOfflineError['code'], sourceClient?: MakaWebRpcClient | null) => void;
  onSessionUpdated: () => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [observation, setObservation] = useState<AgentObservation | null>(null);
  const [entries, setEntries] = useState<MergedHistoryEntry[]>([]);
  const [beforeCursor, setBeforeCursor] = useState<Cursor | null>(null);
  const [roomBeforeId, setRoomBeforeId] = useState<string | null>(null);
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const [roomItems, setRoomItems] = useState<AgentRoomMessage[]>([]);
  const [roomPageParticipants, setRoomPageParticipants] = useState<AgentRoomMember[]>([]);
  const [roomMembers, setRoomMembers] = useState<AgentRoomMember[]>([]);
  const [roomMembersOpen, setRoomMembersOpen] = useState(false);
  const [expandedDeliveryKey, setExpandedDeliveryKey] = useState<string | null>(null);
  const [interactions, setInteractions] = useState<InteractionRecord[]>([]);
  const [respondingId, setRespondingId] = useState<string | null>(null);
  const [preview, setPreview] = useState<LivePreviewSnapshot>(EMPTY_PREVIEW);
  const [loading, setLoading] = useState(true);
  const [stopping, setStopping] = useState(false);
  const [error, setError] = useState('');
  const [actionError, setActionError] = useState('');
  const [watchError, setWatchError] = useState('');
  const [watchNonce, setWatchNonce] = useState(0);
  const draft = props.draft;
  const sending = props.sendState?.status === 'sending';
  const unsettledSend = props.sendState?.status === 'unsettled' ? props.sendState : null;
  const onDraftChangeRef = useRef(props.onDraftChange);
  onDraftChangeRef.current = props.onDraftChange;
  const onSendStateChangeRef = useRef(props.onSendStateChange);
  onSendStateChangeRef.current = props.onSendStateChange;
  const setDraft = useCallback((value: string | ((prev: string) => string)) => {
    onDraftChangeRef.current(value);
  }, []);
  const setSendState = useCallback((value: SessionSendState | null) => {
    onSendStateChangeRef.current(value);
  }, []);
  const [selectedBackend, setSelectedBackend] = useState<AgentBackendPreference | null>(null);
  const [compactHero, setCompactHero] = useState<boolean>(
    () => typeof window !== 'undefined' && window.innerHeight < 480,
  );

  // Keep callback/translator refs stable so parent directory polls/locale toggles never tear down agent.watch.
  const rpcRef = useRef(props.rpc);
  rpcRef.current = props.rpc;
  const onOfflineRef = useRef(props.onOffline);
  onOfflineRef.current = props.onOffline;
  const onSessionUpdatedRef = useRef(props.onSessionUpdated);
  onSessionUpdatedRef.current = props.onSessionUpdated;
  const trRef = useRef(props.tr);
  trRef.current = props.tr;

  const previewAcc = useRef(new LivePreviewAccumulator());
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef(true);
  const prependScrollHeightRef = useRef<number | null>(null);
  const throughRef = useRef<number>(0);
  const rawChunksRef = useRef<AgentHistoryChunk[]>([]);
  const olderChunksRef = useRef<AgentHistoryChunk[]>([]);
  const roomWindowRef = useRef<RoomWindowState<AgentRoomMessage>>({
    raw: [],
    beforeId: null,
    hasOlder: false,
    windowEpoch: 0,
  });
  const roomLoadingOlderRef = useRef(false);
  const roomStaleAnchorsRef = useRef<Map<string, number>>(new Map());
  const roomDirtyGenRef = useRef(0);
  const roomPrefixRefreshInFlightRef = useRef(false);
  const roomLastRevisionRef = useRef<number | null>(null);

  // Coalesce concurrent snapshot refreshes per RPC client generation so a stalled
  // pre-reconnect request can never block or overwrite a newly connected client's snapshot.
  const snapshotSeqRef = useRef(0);
  const snapshotEpochRef = useRef(0);
  const snapshotInFlightClientRef = useRef<MakaWebRpcClient | null>(null);
  const snapshotPendingRef = useRef(false);
  const mountedRef = useRef(true);
  const hasLoadedRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    const onResize = () => setCompactHero(window.innerHeight < 480);
    window.addEventListener('resize', onResize);
    return () => {
      mountedRef.current = false;
      window.removeEventListener('resize', onResize);
    };
  }, []);

  const session = observation?.session ?? props.sessionHint;
  const isRoom = session?.kind === 'room';
  const activeRunId = observation?.run?.runId ?? preview.runId ?? null;

  useEffect(() => {
    if (isRoom) return;
    const preferred =
      observation?.session.backend ??
      observation?.rememberedBackend ??
      props.sessionHint?.backend ??
      props.models[0]?.selection ??
      null;
    setSelectedBackend((prev) => prev ?? preferred);
  }, [isRoom, observation, props.sessionHint, props.models]);

  const loadInteractions = useCallback(async () => {
    const client = props.rpc;
    if (!client) return;
    try {
      const pending = await client.agentQuery('pendingInteractions', {
        sessionId: props.sessionId,
      });
      const records: InteractionRecord[] = [];
      for (const item of pending.entries ?? []) {
        const rec = await client
          .agentQuery('interaction', {
            sessionId: props.sessionId,
            requestId: item.requestId,
          })
          .catch(() => null);
        if (rec && !rec.outcome) records.push(rec);
      }
      if (mountedRef.current) setInteractions(records);
    } catch (cause) {
      if (cause instanceof HostOfflineError && client === rpcRef.current) {
        onOfflineRef.current(cause.code, client);
      }
    }
  }, [props.rpc, props.sessionId]);

  const reconcileVisibleRoomPrefix = useCallback(
    async (through: number) => {
      if (roomPrefixRefreshInFlightRef.current || roomStaleAnchorsRef.current.size === 0) return;
      roomPrefixRefreshInFlightRef.current = true;
      const capturedWindowEpoch = roomWindowRef.current.windowEpoch;
      let shouldFollowUp = false;
      try {
        // Select at most 2 stale anchors nearest to the reader's current scroll position so
        // long Rooms stay strictly O(1) and well within the Web Gateway's 8-stream offer limit.
        const staleEntries = [...roomStaleAnchorsRef.current.entries()].map(([anchor, gen]) => ({
          anchor,
          gen,
        }));
        const items = roomWindowRef.current.raw;
        const el = scrollRef.current;
        let batch: Array<{ anchor: string; gen: number }>;
        if (staleEntries.length <= 2 || !el || el.scrollHeight <= el.clientHeight) {
          batch = staleEntries.slice(0, 2);
        } else {
          const scrollRatio = el.scrollTop / Math.max(1, el.scrollHeight - el.clientHeight);
          const targetIdx = Math.floor(scrollRatio * Math.max(0, items.length - 1));
          const anchorIdx = (id: string) => {
            const idx = items.findIndex((m) => m.id === id);
            return idx >= 0 ? idx : 0;
          };
          batch = [...staleEntries]
            .sort(
              (a, b) =>
                Math.abs(anchorIdx(a.anchor) - targetIdx) -
                Math.abs(anchorIdx(b.anchor) - targetIdx),
            )
            .slice(0, 2);
        }

        const client = props.rpc;
        if (!client) return;
        const { succeeded } = await refreshRoomStaleAnchors(
          batch,
          async (messageId) => {
            const page = await client.agentQuery('history', {
              sessionId: props.sessionId,
              through,
              position: { kind: 'message', messageId },
              includeThinking: true,
              view: 'chat',
            });
            return page.kind === 'room' ? (page.page.items ?? []) : [];
          },
          (page, job) => {
            // Validate BOTH window epoch and dirty generation BEFORE merging so late responses
            // from a reset or superseded window are dropped instead of corrupting current items.
            if (!mountedRef.current) return;
            if (roomWindowRef.current.windowEpoch !== capturedWindowEpoch) return;
            if (roomStaleAnchorsRef.current.get(job.anchor) !== job.gen) return;
            const merged = mergeRawRoomWindow(roomWindowRef.current.raw, page, true);
            roomWindowRef.current = { ...roomWindowRef.current, raw: merged };
            setRoomItems(visibleRoomItems(merged));
          },
          2,
        );
        // Only clear anchors from the same window epoch whose dirty generation did not advance.
        if (roomWindowRef.current.windowEpoch === capturedWindowEpoch) {
          for (const job of succeeded) {
            if (roomStaleAnchorsRef.current.get(job.anchor) === job.gen) {
              roomStaleAnchorsRef.current.delete(job.anchor);
            } else if (roomStaleAnchorsRef.current.has(job.anchor)) {
              shouldFollowUp = true;
            }
          }
        }
      } finally {
        roomPrefixRefreshInFlightRef.current = false;
      }
      if (
        shouldFollowUp &&
        mountedRef.current &&
        roomWindowRef.current.windowEpoch === capturedWindowEpoch &&
        roomStaleAnchorsRef.current.size > 0 &&
        throughRef.current > 0
      ) {
        void reconcileVisibleRoomPrefix(throughRef.current);
      }
    },
    [props.rpc, props.sessionId],
  );

  const runSnapshotOnce = useCallback(
    async (showSpinner: boolean) => {
      const client = props.rpc;
      if (!client) return;
      const epoch = snapshotEpochRef.current;
      const seq = ++snapshotSeqRef.current;
      if (showSpinner && mountedRef.current) setLoading(true);
      try {
        // Read observe first, then pin history to obs.through so observe/history/watch share one fence.
        const obs = await client.agentQuery('observe', {
          sessionId: props.sessionId,
        });
        const hist = await client.agentQuery('history', {
          sessionId: props.sessionId,
          through: obs.through,
          position: { kind: 'tail' },
          includeThinking: true,
          view: 'chat',
        });
        if (
          !mountedRef.current ||
          epoch !== snapshotEpochRef.current ||
          seq !== snapshotSeqRef.current
        ) {
          return;
        }

        setObservation(obs);
        throughRef.current = obs.through;

        if (hist.kind === 'room') {
          const tailItems = hist.page.items ?? [];
          const capturedWindowEpoch = roomWindowRef.current.windowEpoch;
          const preserveOlderAtStart =
            roomWindowRef.current.hasOlder || roomLoadingOlderRef.current;
          // Hot path: merge raw tail (bridging bounded sequence gaps, or cleanly resetting to
          // authoritative tail when a huge burst exceeds the budget) and commit onto the LATEST
          // window state so concurrent older-page loads are never overwritten or split.
          const reconciledTail = await reconcileRoomTail(
            roomWindowRef.current.raw,
            tailItems,
            preserveOlderAtStart,
            async (messageId) => {
              const gapPage = await client.agentQuery('history', {
                sessionId: props.sessionId,
                through: obs.through,
                position: { kind: 'before_message', messageId },
                includeThinking: true,
                view: 'chat',
              });
              if (gapPage.kind !== 'room') return { items: [], before: null };
              return { items: gapPage.page.items ?? [], before: gapPage.page.before ?? null };
            },
          );
          if (
            !mountedRef.current ||
            epoch !== snapshotEpochRef.current ||
            seq !== snapshotSeqRef.current ||
            roomWindowRef.current.windowEpoch !== capturedWindowEpoch
          ) {
            return;
          }
          const nextWindow = commitRoomTail(
            roomWindowRef.current,
            reconciledTail,
            hist.page.before ?? null,
            roomLoadingOlderRef.current,
          );
          roomWindowRef.current = nextWindow;
          setRoomItems(visibleRoomItems(nextWindow.raw));
          setRoomBeforeId(nextWindow.beforeId);
          if (reconciledTail.resetToTail) {
            roomStaleAnchorsRef.current.clear();
          }
          setRoomPageParticipants(hist.page.participants ?? []);
          setEntries([]);
          setBeforeCursor(null);
          hasLoadedRef.current = true;
          setLoading(false);
          try {
            const state = await client.agentQuery('roomState', {
              sessionId: props.sessionId,
            });
            if (
              mountedRef.current &&
              epoch === snapshotEpochRef.current &&
              seq === snapshotSeqRef.current
            ) {
              setRoomMembers(state.members ?? []);
            }
          } catch {
            // Fall back to page participants if roomState is momentarily unavailable.
          }

          // Mark all raw prefix anchors (1:1 with Host's 48-row DB pages, including slid-off items
          // and prior tombstones) with a monotonic dirty generation, then lazily reconcile only the
          // <= 2 anchors near the reader's viewport (concurrency = 2, retaining failed/newer gens).
          if (nextWindow.hasOlder || roomLoadingOlderRef.current) {
            const allPrefixAnchors = computeRoomPrefixAnchors(nextWindow.raw, tailItems, 48);
            if (roomLastRevisionRef.current !== null) {
              const gen = ++roomDirtyGenRef.current;
              for (const anchor of allPrefixAnchors) {
                roomStaleAnchorsRef.current.set(anchor, gen);
              }
            }
            const shouldReconcileNow = !pinnedToBottomRef.current || allPrefixAnchors.length <= 2;
            if (shouldReconcileNow && roomStaleAnchorsRef.current.size > 0) {
              void reconcileVisibleRoomPrefix(obs.through);
            }
          }
        } else {
          const tailChunks = hist.chunks ?? [];
          if (olderChunksRef.current.length > 0) {
            // Preserve previously loaded tail chunks before sliding to the newer tail window.
            olderChunksRef.current = combineHistoryChunks(
              olderChunksRef.current,
              rawChunksRef.current,
            );
            rawChunksRef.current = tailChunks;
            setEntries(
              mergeHistoryChunks(combineHistoryChunks(olderChunksRef.current, tailChunks)),
            );
          } else {
            rawChunksRef.current = tailChunks;
            setEntries(mergeHistoryChunks(tailChunks));
            setBeforeCursor(hist.before ?? null);
          }
          roomWindowRef.current = {
            raw: [],
            beforeId: null,
            hasOlder: false,
            windowEpoch: roomWindowRef.current.windowEpoch + 1,
          };
          roomStaleAnchorsRef.current.clear();
          setRoomItems([]);
          setRoomBeforeId(null);
          if (!snapshotPendingRef.current && previewAcc.current.snapshot().awaitingHistoryHandoff) {
            setPreview(previewAcc.current.clearHandoff());
          }
          hasLoadedRef.current = true;
          setLoading(false);
        }
        setError('');
      } catch (cause) {
        if (!mountedRef.current || epoch !== snapshotEpochRef.current) return;
        if (cause instanceof HostOfflineError) {
          if (client === rpcRef.current) onOfflineRef.current(cause.code, client);
          return;
        }
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        if (mountedRef.current && epoch === snapshotEpochRef.current) {
          setLoading(false);
        }
      }
    },
    [props.rpc, props.sessionId, reconcileVisibleRoomPrefix],
  );

  const runSnapshotOnceRef = useRef(runSnapshotOnce);
  runSnapshotOnceRef.current = runSnapshotOnce;

  const requestSnapshotRefresh = useCallback(async (showSpinner = false) => {
    const client = rpcRef.current;
    if (!client) return;
    if (snapshotInFlightClientRef.current === client) {
      snapshotPendingRef.current = true;
      return;
    }
    snapshotInFlightClientRef.current = client;
    snapshotPendingRef.current = false;
    try {
      await runSnapshotOnceRef.current(showSpinner);
      while (
        snapshotPendingRef.current &&
        mountedRef.current &&
        snapshotInFlightClientRef.current === client &&
        rpcRef.current === client
      ) {
        snapshotPendingRef.current = false;
        await runSnapshotOnceRef.current(false);
      }
    } finally {
      if (snapshotInFlightClientRef.current === client) {
        snapshotInFlightClientRef.current = null;
      }
    }
  }, []);

  const loadEarlierHistory = async () => {
    if (loadingEarlier || roomLoadingOlderRef.current) return;
    const targetRoomBeforeId = roomWindowRef.current.beforeId ?? roomBeforeId;
    if (isRoom ? !targetRoomBeforeId : !beforeCursor) return;
    setLoadingEarlier(true);
    if (isRoom) roomLoadingOlderRef.current = true;
    const capturedWindowEpoch = roomWindowRef.current.windowEpoch;
    const el = scrollRef.current;
    if (el) prependScrollHeightRef.current = el.scrollHeight;
    const client = props.rpc;
    if (!client) {
      roomLoadingOlderRef.current = false;
      setLoadingEarlier(false);
      return;
    }
    try {
      const page = await client.agentQuery('history', {
        sessionId: props.sessionId,
        through: throughRef.current || null,
        position: isRoom
          ? { kind: 'before_message', messageId: targetRoomBeforeId! }
          : { kind: 'before', cursor: beforeCursor! },
        includeThinking: true,
        view: 'chat',
      });
      if (!mountedRef.current) return;
      if (page.kind === 'room') {
        const res = commitRoomOlderPage(
          roomWindowRef.current,
          capturedWindowEpoch,
          page.page.items ?? [],
          page.page.before ?? null,
        );
        if (!res.applied) {
          prependScrollHeightRef.current = null;
          return;
        }
        roomWindowRef.current = res.next;
        setRoomItems(visibleRoomItems(res.next.raw));
        setRoomBeforeId(res.next.beforeId);
        if (page.page.participants?.length) {
          setRoomPageParticipants((prev) => {
            const byKey = indexRoomMembers(prev);
            for (const p of page.page.participants ?? []) {
              byKey.set(roomMemberKey(p), p);
            }
            return [...byKey.values()];
          });
        }
      } else if (page.kind === 'ready') {
        const older = page.chunks ?? [];
        olderChunksRef.current = combineHistoryChunks(older, olderChunksRef.current);
        setEntries(
          mergeHistoryChunks(combineHistoryChunks(olderChunksRef.current, rawChunksRef.current)),
        );
        setBeforeCursor(page.before ?? null);
      }
    } catch (cause) {
      prependScrollHeightRef.current = null;
      if (cause instanceof HostOfflineError) {
        if (client === rpcRef.current) onOfflineRef.current(cause.code, client);
        return;
      }
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      roomLoadingOlderRef.current = false;
      if (mountedRef.current) setLoadingEarlier(false);
    }
  };

  // Open agent.watch strictly on (rpc, sessionId, watchNonce) — never torn down by parent re-renders.
  useEffect(() => {
    const client = props.rpc;
    if (!client) return;
    let active = true;
    // Advance snapshot epoch whenever a fresh RPC client takes over so any stalled
    // pre-reconnect snapshot cannot block or overwrite this connection's initial observe/history.
    snapshotEpochRef.current += 1;
    snapshotInFlightClientRef.current = null;
    snapshotPendingRef.current = false;
    const isInitialLoad = !hasLoadedRef.current;
    if (isInitialLoad) {
      previewAcc.current.reset();
      olderChunksRef.current = [];
      rawChunksRef.current = [];
      roomWindowRef.current = {
        raw: [],
        beforeId: null,
        hasOlder: false,
        windowEpoch: roomWindowRef.current.windowEpoch + 1,
      };
      roomLoadingOlderRef.current = false;
      roomStaleAnchorsRef.current.clear();
      roomLastRevisionRef.current = null;
      setPreview(EMPTY_PREVIEW);
      setInteractions([]);
      setBeforeCursor(null);
      pinnedToBottomRef.current = true;
    }
    setWatchError('');

    let stopWatch: (() => void) | null = null;
    void requestSnapshotRefresh(isInitialLoad).then(() => {
      if (!active) return;
      void loadInteractions();
      stopWatch = client.agentSubscribe(
        'watch',
        { sessionId: props.sessionId, after: throughRef.current },
        (page) => {
          if (!active) return;
          setWatchError('');
          if (page.kind === 'preview') {
            const snap = previewAcc.current.apply(page.page);
            setPreview(snap);
            // PreviewPage::Empty signals handoff to canonical history — refresh immediately.
            if (page.page.kind === 'empty') {
              void requestSnapshotRefresh(false);
            }
          } else if (page.kind === 'events') {
            throughRef.current = Math.max(throughRef.current, page.through);
            void requestSnapshotRefresh(false);
            void loadInteractions();
          } else if (page.kind === 'room') {
            roomLastRevisionRef.current = page.revision;
            throughRef.current = Math.max(throughRef.current, page.through);
            void requestSnapshotRefresh(false);
          } else if (page.kind === 'interactions') {
            void loadInteractions();
          }
        },
        (err) => {
          if (!active) return;
          if (err instanceof HostOfflineError) {
            if (client === rpcRef.current) onOfflineRef.current(err.code, client);
            return;
          }
          setWatchError(err.message || trRef.current('Live updates paused.'));
        },
      );
    });

    return () => {
      active = false;
      stopWatch?.();
    };
  }, [props.rpc, props.sessionId, watchNonce, requestSnapshotRefresh, loadInteractions]);

  // Preserve scroll anchor when prepending older messages; auto-follow only when reader is pinned to bottom.
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (prependScrollHeightRef.current !== null) {
      const delta = el.scrollHeight - prependScrollHeightRef.current;
      prependScrollHeightRef.current = null;
      if (delta > 0) el.scrollTop += delta;
      return;
    }
    if (pinnedToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [
    entries.length,
    roomItems.length,
    preview.body.length,
    preview.thinking.length,
    preview.tools.length,
    interactions.length,
  ]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const pinned = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    pinnedToBottomRef.current = pinned;
    if (!pinned && isRoom && roomStaleAnchorsRef.current.size > 0 && throughRef.current > 0) {
      void reconcileVisibleRoomPrefix(throughRef.current);
    }
  };

  const sendMessage = async () => {
    const submittedRaw = draft;
    const text = submittedRaw.trim();
    if (!text || sending || unsettledSend) return;
    setSendState({ status: 'sending' });
    setActionError('');
    pinnedToBottomRef.current = true;
    let settled = true;
    const client = props.rpc;
    if (!client) {
      setSendState(null);
      return;
    }
    try {
      const result = await client.agentMutate('send', {
        sessionId: props.sessionId,
        message: text,
        mentions: [],
        replyTo: null,
        onComplete: null,
        attachments: [],
        ...(isRoom
          ? {}
          : {
              quotes: [],
              delivery: 'steer',
              expectedRunId: activeRunId,
              backend: selectedBackend,
            }),
      });
      if (result.kind === 'rejected') {
        if (mountedRef.current) {
          setActionError(props.tr('Could not send message ({reason}).', { reason: result.reason }));
        }
        return;
      }
      if (result.kind === 'not_your_worker') {
        if (mountedRef.current) {
          setActionError(props.tr('Could not send message.'));
        }
        return;
      }
      // Clear only the exact submitted draft so typing while the RPC is in flight is never lost.
      setDraft((current) => (current === submittedRaw ? '' : current));
      if (mountedRef.current) {
        void requestSnapshotRefresh(false);
      }
      onSessionUpdatedRef.current();
    } catch (cause) {
      if (cause instanceof MutationUnsettledError) {
        settled = false;
        setSendState({ status: 'unsettled', reference: String(cause.reference ?? '') });
        if (mountedRef.current) {
          void requestSnapshotRefresh(false);
        }
        return;
      }
      if (cause instanceof HostOfflineError) {
        if (client === rpcRef.current) onOfflineRef.current(cause.code, client);
        return;
      }
      if (mountedRef.current) {
        setActionError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (settled) setSendState(null);
    }
  };

  const stopRun = async () => {
    const client = props.rpc;
    if (!client || !activeRunId || stopping) return;
    setStopping(true);
    setActionError('');
    try {
      await client.agentMutate('stop', {
        sessionId: props.sessionId,
        runId: activeRunId,
      });
    } catch (cause) {
      if (cause instanceof HostOfflineError) {
        if (client === rpcRef.current) onOfflineRef.current(cause.code, client);
        return;
      }
      setActionError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setStopping(false);
    }
  };

  const respondInteraction = async (requestId: string, answer: InteractionAnswer) => {
    const client = props.rpc;
    if (!client || respondingId) return;
    setRespondingId(requestId);
    setActionError('');
    try {
      const result = await client.agentMutate('respond', {
        sessionId: props.sessionId,
        requestId,
        answer,
      });
      if (result && result.kind === 'rejected') {
        setActionError(formatInteractionRejection(result.reason, props.tr));
      }
      await Promise.all([loadInteractions(), requestSnapshotRefresh(false)]);
    } catch (cause) {
      if (cause instanceof MutationUnsettledError) {
        setActionError(
          props.tr('Connection interrupted after responding. Checking pending requests…'),
        );
        await Promise.all([loadInteractions(), requestSnapshotRefresh(false)]);
        return;
      }
      if (cause instanceof HostOfflineError) {
        if (client === rpcRef.current) onOfflineRef.current(cause.code, client);
        return;
      }
      setActionError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setRespondingId(null);
    }
  };

  const handleKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void sendMessage();
    }
  };

  const showLivePreview =
    !isRoom &&
    (preview.body.length > 0 ||
      preview.thinking.length > 0 ||
      preview.tools.length > 0 ||
      Boolean(observation?.run));

  const isEmptyHero = !loading && !isRoom && entries.length === 0 && !showLivePreview;

  const hostNames = useMemo(() => buildHostNameMap(props.hosts), [props.hosts]);
  const memberIndex = useMemo(() => {
    const merged = indexRoomMembers(roomPageParticipants);
    for (const member of roomMembers) {
      merged.set(roomMemberKey(member), member);
    }
    return merged;
  }, [roomMembers, roomPageParticipants]);
  const activeRoomMembers = useMemo(() => roomMembers.filter((m) => !m.unavailable), [roomMembers]);
  const insertMention = useCallback(
    (member: AgentRoomMember) => {
      const token = formatRoomMentionToken(member, hostNames);
      setDraft((prev) => {
        if (!prev.trim()) return `${token} `;
        const sep = prev.endsWith(' ') || prev.endsWith('\n') ? '' : ' ';
        return `${prev}${sep}${token} `;
      });
    },
    [hostNames, setDraft],
  );

  // Desktop Composer card: 24px radius, 8px padding, concentric 32px (16px radius) round primary button.
  const composerBlock = (
    <div className="mx-auto w-full max-w-[740px] space-y-2.5">
      {interactions.map((record) => (
        <InteractionCard
          key={record.requestId}
          record={record}
          disabled={respondingId === record.requestId}
          onRespond={(answer) => void respondInteraction(record.requestId, answer)}
          tr={props.tr}
        />
      ))}

      {watchError && (
        <div
          role="status"
          className="flex items-center justify-between gap-3 rounded-[12px] bg-card px-3.5 py-2 text-xs text-warning"
        >
          <span className="min-w-0 truncate">{watchError}</span>
          <button
            type="button"
            onClick={() => setWatchNonce((n) => n + 1)}
            className="shrink-0 rounded-[6px] bg-card-raised px-2.5 py-1 text-xs font-medium text-ink hover:bg-pressed"
          >
            {props.tr('Reconnect')}
          </button>
        </div>
      )}

      {unsettledSend && (
        <div
          role="status"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[12px] bg-card px-3.5 py-2 text-xs text-warning"
        >
          <span className="min-w-0 flex-1">
            {props.tr('Connection interrupted after sending. Check above before resending.')}
          </span>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={() => {
                setDraft('');
                setSendState(null);
              }}
              className="rounded-[6px] bg-panel px-2.5 py-1 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink"
            >
              {props.tr('Clear draft')}
            </button>
            <button
              type="button"
              onClick={() => setSendState(null)}
              className="rounded-[6px] bg-card-raised px-2.5 py-1 text-xs font-medium text-ink hover:bg-pressed"
            >
              {props.tr('Allow resend')}
            </button>
          </div>
        </div>
      )}

      {(actionError || error) && (
        <div role="alert" className="rounded-[12px] bg-card px-3.5 py-2 text-xs text-danger">
          {actionError || error}
        </div>
      )}

      <div
        className={`flex flex-col gap-2 rounded-[24px] border border-line bg-card p-2 transition-colors focus-within:border-muted/45 ${
          isEmptyHero ? 'min-h-[120px] justify-between' : ''
        }`}
      >
        {isRoom && activeRoomMembers.length > 0 && (
          <div className="flex items-center gap-1.5 overflow-x-auto px-1.5 pt-1">
            {activeRoomMembers.map((member) => {
              const key = roomMemberKey(member);
              return (
                <button
                  key={key}
                  type="button"
                  onClick={() => insertMention(member)}
                  className="inline-flex shrink-0 items-center gap-1 rounded-full bg-panel px-2.5 py-0.5 text-[11px] font-medium text-secondary transition-colors hover:bg-pressed hover:text-ink"
                >
                  <span className="text-muted">@</span>
                  <span className="max-w-[180px] truncate">
                    {formatRoomMemberName(member, hostNames)}
                  </span>
                </button>
              );
            })}
          </div>
        )}
        <textarea
          rows={isEmptyHero ? 3 : 2}
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            if (actionError) setActionError('');
          }}
          onKeyDown={handleKeyDown}
          placeholder={isRoom ? props.tr('Message room…') : props.tr('Message or run a task…')}
          className="max-h-44 w-full resize-none bg-transparent px-2.5 pt-1.5 text-[16px] leading-[24px] text-ink placeholder:text-muted outline-none focus:outline-none focus-visible:outline-none md:text-[14px]"
        />
        <div className="flex items-center gap-1">
          <div className="min-w-0 flex-1">
            {!isRoom && props.models.length > 0 && (
              <select
                aria-label={props.tr('Model')}
                value={backendKey(selectedBackend)}
                onChange={(e) => {
                  const match = props.models.find(
                    (m) => backendKey(m.selection) === e.target.value,
                  );
                  if (match) setSelectedBackend(match.selection);
                }}
                className="h-8 max-w-[220px] truncate rounded-[8px] bg-transparent px-2 text-[13px] text-secondary transition-colors hover:bg-pressed hover:text-ink outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 md:max-w-[260px]"
              >
                {props.models.map((choice) => {
                  const key = backendKey(choice.selection);
                  return (
                    <option key={key} value={key}>
                      {choice.label}
                    </option>
                  );
                })}
              </select>
            )}
          </div>

          {activeRunId && !draft.trim() ? (
            <button
              type="button"
              disabled={stopping || !props.rpc}
              onClick={() => void stopRun()}
              aria-label={props.tr('Stop')}
              className="relative flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-action text-on-action transition-colors before:absolute before:-inset-1.5 hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:before:inset-0"
            >
              <Square className="h-3.5 w-3.5 fill-current" />
            </button>
          ) : (
            <button
              type="button"
              disabled={!props.rpc || sending || Boolean(unsettledSend) || !draft.trim()}
              onClick={() => void sendMessage()}
              aria-label={props.tr('Send')}
              className="relative flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-action text-on-action transition-colors before:absolute before:-inset-1.5 hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:before:inset-0"
            >
              {sending ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <ArrowUp className="h-4 w-4" />
              )}
            </button>
          )}
        </div>
      </div>
    </div>
  );

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col bg-panel">
      {/* Header: generous touch target on mobile, clean borderless bar matching Desktop */}
      <header className="flex h-12 shrink-0 items-center justify-between gap-2 px-2 md:gap-3 md:px-4">
        <div className="flex min-w-0 items-center gap-1.5 md:gap-2">
          <button
            type="button"
            onClick={props.onBack}
            aria-label={props.tr('Back')}
            className="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-[10px] text-muted transition-colors hover:bg-card hover:text-ink md:h-8 md:w-8 md:rounded-[8px]"
          >
            <ArrowLeft className="h-4 w-4" />
          </button>
          <div className="min-w-0">
            <h2 className="truncate text-[14px] font-semibold text-ink">
              {session?.title || props.sessionId}
            </h2>
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-2 pr-2 text-xs text-muted md:pr-0">
          {isRoom && (
            <button
              type="button"
              onClick={() => setRoomMembersOpen(true)}
              aria-label={props.tr('Room members')}
              className="inline-flex h-8 items-center gap-1.5 rounded-[8px] px-2.5 text-xs font-medium text-secondary transition-colors hover:bg-card hover:text-ink"
            >
              <Users className="h-3.5 w-3.5" />
              <span>{activeRoomMembers.length}</span>
            </button>
          )}
          {activeRunId && (
            <span className="inline-flex items-center gap-1.5 text-accent-text">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              <span className="hidden sm:inline">{props.tr('Working…')}</span>
            </span>
          )}
          {props.reconnecting ? (
            <span className="inline-flex items-center gap-1.5 text-warning">
              <span className="h-2 w-2 animate-pulse rounded-full bg-warning" />
              <span>{props.tr('Reconnecting…')}</span>
            </span>
          ) : (
            <span className="hidden items-center gap-1.5 md:inline-flex">
              <span
                className={`h-2 w-2 rounded-full ${watchError ? 'bg-warning' : 'bg-success'}`}
              />
              <span>{props.host.displayName}</span>
            </span>
          )}
        </div>
      </header>

      {isEmptyHero ? (
        <div className="flex min-h-0 flex-1 flex-col md:items-center md:justify-center md:overflow-y-auto md:px-6 md:py-10">
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center px-4 md:flex-none md:w-full md:max-w-[740px] md:px-0">
            <HeroMark size={compactHero ? 36 : 56} />
            <h1 className="mt-5 text-center text-[24px] leading-[30px] font-normal tracking-[-0.6px] text-ink md:mb-6 md:text-[28px] md:leading-[34px]">
              {props.tr('What can I help with?')}
            </h1>
            <div className="hidden w-full md:block">{composerBlock}</div>
          </div>
          <footer className="shrink-0 px-3 pt-2 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:hidden">
            {composerBlock}
          </footer>
        </div>
      ) : (
        <>
          <div
            ref={scrollRef}
            onScroll={handleScroll}
            className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-5 md:py-6"
          >
            <div className="mx-auto w-full max-w-[740px] space-y-5">
              {loading ? (
                <div className="flex justify-center py-16">
                  <Loader2 className="h-5 w-5 animate-spin text-muted" />
                </div>
              ) : isRoom ? (
                roomItems.length === 0 ? (
                  <div className="py-16 text-center text-[13px] text-muted">
                    {props.tr('No messages yet.')}
                  </div>
                ) : (
                  <>
                    {roomBeforeId && (
                      <div className="flex justify-center pb-1">
                        <button
                          type="button"
                          disabled={loadingEarlier}
                          onClick={() => void loadEarlierHistory()}
                          className="h-10 rounded-[8px] bg-card px-3.5 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40 md:h-8"
                        >
                          {loadingEarlier
                            ? props.tr('Loading…')
                            : props.tr('Load earlier messages')}
                        </button>
                      </div>
                    )}
                    {roomItems.map((item) => {
                      const sender = formatRoomAuthor(
                        item.author,
                        memberIndex,
                        hostNames,
                        props.tr('You'),
                      );
                      const states = item.deliveryStates ?? [];
                      return (
                        <article key={item.id} className="space-y-1.5">
                          <div className="flex items-center gap-2 text-xs text-muted">
                            <span className="font-medium text-secondary">{sender}</span>
                            <span>{formatRelative(item.at)}</span>
                          </div>
                          <div className="text-[14px] leading-[1.6] text-ink">
                            <Markdown
                              content={item.content.text}
                              copyLabel={props.tr('Copy')}
                              copiedLabel={props.tr('Copied')}
                            />
                          </div>
                          {states.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                              {states.map((state, idx) => {
                                const pillKey = `${item.id}:${state.sessionId}:${idx}`;
                                return (
                                  <RoomDeliveryPill
                                    key={pillKey}
                                    state={state}
                                    targetLabel={formatDeliveryTarget(
                                      state.sessionId,
                                      memberIndex,
                                      hostNames,
                                    )}
                                    expanded={expandedDeliveryKey === pillKey}
                                    onToggle={() =>
                                      setExpandedDeliveryKey((prev) =>
                                        prev === pillKey ? null : pillKey,
                                      )
                                    }
                                    tr={props.tr}
                                  />
                                );
                              })}
                            </div>
                          )}
                        </article>
                      );
                    })}
                  </>
                )
              ) : (
                <>
                  {beforeCursor && (
                    <div className="flex justify-center pb-1">
                      <button
                        type="button"
                        disabled={loadingEarlier}
                        onClick={() => void loadEarlierHistory()}
                        className="h-8 rounded-[8px] bg-card px-3.5 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40"
                      >
                        {loadingEarlier ? props.tr('Loading…') : props.tr('Load earlier messages')}
                      </button>
                    </div>
                  )}

                  {entries.map((entry) => {
                    if (entry.role === 'user') {
                      return (
                        <div key={entry.key} className="flex justify-end">
                          <div className="max-w-[88%] rounded-[18px] bg-card px-4 py-2.5 text-[14px] leading-[1.55] whitespace-pre-wrap text-ink sm:max-w-[80%]">
                            {entry.body}
                          </div>
                        </div>
                      );
                    }
                    if (entry.role === 'failure') {
                      return (
                        <div
                          key={entry.key}
                          role="alert"
                          className="rounded-[12px] bg-card px-3.5 py-2.5 text-[13px] text-danger"
                        >
                          {entry.body}
                        </div>
                      );
                    }
                    return (
                      <article key={entry.key} className="space-y-3">
                        {entry.thinking && (
                          <CollapsibleThought text={entry.thinking} tr={props.tr} />
                        )}
                        {entry.tools.length > 0 && (
                          <div className="space-y-1.5">
                            {entry.tools.map((tool) => (
                              <div
                                key={tool.toolUseId}
                                className="flex items-center gap-2 rounded-[10px] bg-card px-3 py-1.5 text-xs"
                              >
                                <Wrench className="h-3.5 w-3.5 shrink-0 text-muted" />
                                <span className="font-mono font-medium text-ink">
                                  {tool.title || tool.name}
                                </span>
                                {tool.isError && (
                                  <span className="text-danger">{props.tr('Failed')}</span>
                                )}
                                {tool.summary && (
                                  <span className="truncate text-muted">{tool.summary}</span>
                                )}
                              </div>
                            ))}
                          </div>
                        )}
                        {entry.body && (
                          <div className="text-[14px] leading-[1.6] text-ink">
                            <Markdown
                              content={entry.body}
                              copyLabel={props.tr('Copy')}
                              copiedLabel={props.tr('Copied')}
                            />
                          </div>
                        )}
                      </article>
                    );
                  })}

                  {showLivePreview && (
                    <article className="space-y-3">
                      {preview.thinking && (
                        <CollapsibleThought text={preview.thinking} defaultOpen tr={props.tr} />
                      )}
                      {preview.tools.length > 0 && (
                        <div className="space-y-1.5">
                          {preview.tools.map((tool) => (
                            <div
                              key={tool.toolUseId}
                              className="flex items-center gap-2 rounded-[10px] bg-card px-3 py-1.5 text-xs"
                            >
                              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-accent-text" />
                              <span className="font-mono font-medium text-ink">{tool.name}</span>
                              {tool.inputPreview && (
                                <span className="truncate font-mono text-muted">
                                  {tool.inputPreview}
                                </span>
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                      {preview.body ? (
                        <div className="text-[14px] leading-[1.6] text-ink">
                          <Markdown
                            content={preview.body}
                            copyLabel={props.tr('Copy')}
                            copiedLabel={props.tr('Copied')}
                          />
                        </div>
                      ) : (
                        <div className="inline-flex items-center gap-2 text-xs text-muted">
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          <span>{props.tr('Thinking…')}</span>
                        </div>
                      )}
                    </article>
                  )}
                </>
              )}
            </div>
          </div>

          <footer className="shrink-0 px-3 pt-2 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-5 md:pt-2 md:pb-4">
            {composerBlock}
          </footer>
        </>
      )}

      {isRoom && props.rpc && (
        <RoomMembersDialog
          open={roomMembersOpen}
          onOpenChange={setRoomMembersOpen}
          rpc={props.rpc}
          roomId={props.sessionId}
          host={props.host}
          hosts={props.hosts}
          localSessions={props.localSessions}
          members={roomMembers}
          hostNames={hostNames}
          onUpdated={() => void requestSnapshotRefresh(false)}
          onOffline={(code) => onOfflineRef.current(code, props.rpc)}
          tr={props.tr}
        />
      )}
    </div>
  );
}

function RoomDeliveryPill(props: {
  state: AgentRoomDeliveryState;
  targetLabel: string;
  expanded: boolean;
  onToggle: () => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const { state } = props;
  let statusLabel = '';
  let tone = 'bg-card text-muted';
  let spinning = false;
  let reason: string | null = null;

  switch (state.kind) {
    case 'queued':
      statusLabel = props.tr('Queued');
      break;
    case 'working':
      statusLabel = props.tr('Working');
      tone = 'bg-card text-accent-text';
      spinning = true;
      break;
    case 'waiting':
      statusLabel = props.tr('Waiting');
      tone = 'bg-card text-warning';
      break;
    case 'replied':
      statusLabel = props.tr('Replied');
      tone = 'bg-card text-success';
      break;
    case 'reacted':
      statusLabel = state.emoji;
      break;
    case 'silent':
      statusLabel = props.tr('Finished');
      break;
    case 'stopped':
      statusLabel = props.tr('Stopped');
      break;
    case 'failed':
      statusLabel = props.tr('Failed');
      tone = 'bg-card text-danger';
      reason = state.reason ?? null;
      break;
    case 'rejected':
      statusLabel = props.tr('Rejected');
      tone = 'bg-card text-danger';
      reason = state.reason;
      break;
  }

  const content = (
    <>
      {spinning && <Loader2 className="h-3 w-3 shrink-0 animate-spin" />}
      <span className="max-w-[180px] truncate text-secondary">{props.targetLabel}</span>
      <span>·</span>
      <span>{statusLabel}</span>
    </>
  );

  if (!reason) {
    return (
      <span
        className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[11px] font-medium ${tone}`}
      >
        {content}
      </span>
    );
  }

  return (
    <div className="inline-flex flex-col items-start gap-1">
      <button
        type="button"
        aria-expanded={props.expanded}
        onClick={props.onToggle}
        className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[11px] font-medium transition-opacity hover:opacity-85 ${tone}`}
      >
        {content}
      </button>
      {props.expanded && (
        <span className="max-w-[360px] rounded-[8px] bg-card px-2.5 py-1 text-[11px] break-words text-danger">
          {reason}
        </span>
      )}
    </div>
  );
}

function RoomMembersDialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  rpc: MakaWebRpcClient;
  roomId: string;
  host: ServerHostEntry;
  hosts: ServerHostEntry[];
  localSessions: AgentSession[];
  members: AgentRoomMember[];
  hostNames: ReadonlyMap<string, string>;
  onUpdated: () => void;
  onOffline: (code?: HostOfflineError['code']) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const [selectedRootId, setSelectedRootId] = useState<string>(props.host.rootId);
  const [remoteAgents, setRemoteAgents] = useState<
    Array<{ id: string; title: string; workspacePath: string }>
  >([]);
  const [remoteNextCursor, setRemoteNextCursor] = useState<string | null>(null);
  const [loadingRemote, setLoadingRemote] = useState(false);
  const [loadingMoreRemote, setLoadingMoreRemote] = useState(false);
  const [candidateQuery, setCandidateQuery] = useState('');
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [dialogError, setDialogError] = useState('');
  const remoteRequestSeqRef = useRef(0);
  const onOfflineRef = useRef(props.onOffline);
  onOfflineRef.current = props.onOffline;

  const availableHosts = useMemo(() => {
    const others = props.hosts.filter(
      (h) => h.rootId !== props.host.rootId && h.online && h.revokedAtMs === null,
    );
    return [props.host, ...others];
  }, [props.host, props.hosts]);

  useEffect(() => {
    if (!availableHosts.some((h) => h.rootId === selectedRootId)) {
      setSelectedRootId(props.host.rootId);
    }
  }, [availableHosts, selectedRootId, props.host.rootId]);

  const memberKeys = useMemo(
    () => new Set(props.members.filter((m) => !m.unavailable).map((m) => roomMemberKey(m))),
    [props.members],
  );

  useEffect(() => {
    if (!props.open) return;
    const seq = ++remoteRequestSeqRef.current;
    setDialogError('');
    setRemoteNextCursor(null);
    setLoadingMoreRemote(false);
    if (selectedRootId === props.host.rootId) {
      setRemoteAgents([]);
      setLoadingRemote(false);
      return;
    }
    const query = candidateQuery.trim() || null;
    setLoadingRemote(true);
    void props.rpc
      .agentQuery('sessionList', {
        rootId: selectedRootId,
        kind: 'agent',
        query,
        limit: 50,
      })
      .then((res) => {
        if (seq !== remoteRequestSeqRef.current) return;
        setRemoteAgents(
          (res.sessions ?? [])
            .filter((s) => !s.archived && s.kind === 'agent')
            .map((s) => ({ id: s.id, title: s.title, workspacePath: s.workspacePath })),
        );
        setRemoteNextCursor(res.nextCursor ?? null);
      })
      .catch((cause) => {
        if (seq !== remoteRequestSeqRef.current) return;
        if (cause instanceof HostOfflineError) {
          onOfflineRef.current(cause.code);
          return;
        }
        setRemoteAgents([]);
        setDialogError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (seq === remoteRequestSeqRef.current) setLoadingRemote(false);
      });
    return () => {
      remoteRequestSeqRef.current += 1;
    };
  }, [props.open, selectedRootId, candidateQuery, props.host.rootId, props.rpc]);

  const loadMoreRemoteAgents = async () => {
    if (!remoteNextCursor || loadingMoreRemote || selectedRootId === props.host.rootId) return;
    const seq = remoteRequestSeqRef.current;
    setLoadingMoreRemote(true);
    setDialogError('');
    try {
      const res = await props.rpc.agentQuery('sessionList', {
        rootId: selectedRootId,
        kind: 'agent',
        query: candidateQuery.trim() || null,
        cursor: remoteNextCursor,
        limit: 50,
      });
      if (seq !== remoteRequestSeqRef.current) return;
      const incoming = (res.sessions ?? [])
        .filter((s) => !s.archived && s.kind === 'agent')
        .map((s) => ({ id: s.id, title: s.title, workspacePath: s.workspacePath }));
      setRemoteAgents((prev) => {
        const seen = new Set(prev.map((item) => item.id));
        const merged = [...prev];
        for (const item of incoming) {
          if (!seen.has(item.id)) {
            seen.add(item.id);
            merged.push(item);
          }
        }
        return merged;
      });
      setRemoteNextCursor(res.nextCursor ?? null);
    } catch (cause) {
      if (seq !== remoteRequestSeqRef.current) return;
      if (cause instanceof HostOfflineError) {
        props.onOffline(cause.code);
        return;
      }
      setDialogError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (seq === remoteRequestSeqRef.current) setLoadingMoreRemote(false);
    }
  };

  const candidates = useMemo(() => {
    const isLocal = selectedRootId === props.host.rootId;
    const queryLower = candidateQuery.trim().toLowerCase();
    const raw = isLocal
      ? props.localSessions
          .filter((s) => {
            if (s.kind !== 'agent' || s.archived) return false;
            if (!queryLower) return true;
            return (
              s.title.toLowerCase().includes(queryLower) ||
              s.workspace.path.toLowerCase().includes(queryLower)
            );
          })
          .map((s) => ({ id: s.id, title: s.title, workspacePath: s.workspace.path }))
      : remoteAgents;
    return raw.filter((item) => {
      const key = isLocal ? item.id : `maka://root/${selectedRootId}/session/${item.id}`;
      return !memberKeys.has(key);
    });
  }, [
    selectedRootId,
    candidateQuery,
    props.host.rootId,
    props.localSessions,
    remoteAgents,
    memberKeys,
  ]);

  const addMember = async (candidate: { id: string; title: string }) => {
    const isLocal = selectedRootId === props.host.rootId;
    const key = isLocal ? candidate.id : `maka://root/${selectedRootId}/session/${candidate.id}`;
    setBusyKey(key);
    setDialogError('');
    try {
      const targetHost = availableHosts.find((h) => h.rootId === selectedRootId);
      await props.rpc.agentMutate('roomManage', {
        sessionId: props.roomId,
        action: isLocal
          ? { kind: 'add_members', memberSessionIds: [candidate.id] }
          : {
              kind: 'add_remote_member',
              rootId: selectedRootId,
              sessionId: candidate.id,
              memberTitle: candidate.title,
              rootName: targetHost?.displayName ?? null,
            },
      });
      props.onUpdated();
    } catch (cause) {
      if (cause instanceof HostOfflineError) {
        props.onOffline(cause.code);
        return;
      }
      setDialogError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyKey(null);
    }
  };

  const removeMember = async (member: AgentRoomMember) => {
    const key = roomMemberKey(member);
    setBusyKey(key);
    setDialogError('');
    try {
      await props.rpc.agentMutate('roomManage', {
        sessionId: props.roomId,
        action: member.rootId
          ? { kind: 'remove_remote_member', rootId: member.rootId, sessionId: member.sessionId }
          : { kind: 'remove_members', memberSessionIds: [member.sessionId] },
      });
      props.onUpdated();
    } catch (cause) {
      if (cause instanceof HostOfflineError) {
        props.onOffline(cause.code);
        return;
      }
      setDialogError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyKey(null);
    }
  };

  const activeMembers = props.members.filter((m) => !m.unavailable);

  return (
    <ModalDialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={props.tr('Room members')}
      closeLabel={props.tr('Close')}
    >
      <div className="space-y-4">
        {dialogError && (
          <div role="alert" className="rounded-[10px] bg-card px-3 py-2 text-xs text-danger">
            {dialogError}
          </div>
        )}

        <div className="space-y-1.5">
          {activeMembers.length === 0 ? (
            <p className="py-2 text-xs text-muted">{props.tr('No members yet.')}</p>
          ) : (
            activeMembers.map((member) => {
              const key = roomMemberKey(member);
              const remoteHost = member.rootId
                ? props.hosts.find((h) => h.rootId === member.rootId)
                : null;
              const online = member.rootId ? Boolean(remoteHost?.online) : true;
              return (
                <div
                  key={key}
                  className="flex items-center justify-between gap-2 rounded-[10px] bg-card px-3 py-2"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span
                      className={`h-2 w-2 shrink-0 rounded-full ${online ? 'bg-success' : 'bg-muted/50'}`}
                    />
                    <span className="truncate text-[13px] font-medium text-ink">
                      {formatRoomMemberName(member, props.hostNames)}
                    </span>
                  </div>
                  <button
                    type="button"
                    disabled={busyKey !== null}
                    onClick={() => void removeMember(member)}
                    aria-label={`${props.tr('Remove')} ${formatRoomMemberName(member, props.hostNames)}`}
                    className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-[6px] text-muted transition-colors hover:bg-pressed hover:text-ink disabled:opacity-40"
                  >
                    {busyKey === key ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <X className="h-3.5 w-3.5" />
                    )}
                  </button>
                </div>
              );
            })
          )}
        </div>

        <div className="space-y-2 border-t border-line pt-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-medium text-secondary">{props.tr('Add member')}</span>
            {availableHosts.length > 1 && (
              <select
                aria-label={props.tr('Computer')}
                value={selectedRootId}
                onChange={(e) => setSelectedRootId(e.target.value)}
                className="h-7 max-w-[200px] truncate rounded-[7px] bg-card px-2 text-xs text-ink outline-none focus-visible:outline-solid focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              >
                {availableHosts.map((h) => (
                  <option key={h.rootId} value={h.rootId}>
                    {h.displayName}
                  </option>
                ))}
              </select>
            )}
          </div>

          <input
            type="search"
            value={candidateQuery}
            onChange={(e) => setCandidateQuery(e.target.value)}
            placeholder={props.tr('Search')}
            aria-label={props.tr('Search')}
            className="h-8 w-full rounded-[8px] border border-line bg-panel px-2.5 text-xs text-ink placeholder:text-muted outline-none focus-visible:border-accent"
          />

          {selectedRootId !== props.host.rootId && loadingRemote ? (
            <div className="flex justify-center py-4">
              <Loader2 className="h-4 w-4 animate-spin text-muted" />
            </div>
          ) : (
            <>
              {candidates.length === 0 ? (
                <p className="py-2 text-xs text-muted">
                  {props.tr('No available agents on this computer.')}
                </p>
              ) : (
                <div className="max-h-52 space-y-1 overflow-y-auto">
                  {candidates.map((candidate) => {
                    const isLocal = selectedRootId === props.host.rootId;
                    const key = isLocal
                      ? candidate.id
                      : `maka://root/${selectedRootId}/session/${candidate.id}`;
                    return (
                      <button
                        key={key}
                        type="button"
                        disabled={busyKey !== null}
                        onClick={() => void addMember(candidate)}
                        className="flex w-full items-center justify-between gap-2 rounded-[10px] px-3 py-2 text-left transition-colors hover:bg-card disabled:opacity-40"
                      >
                        <div className="min-w-0">
                          <div className="truncate text-[13px] font-medium text-ink">
                            {candidate.title}
                          </div>
                          {candidate.workspacePath && (
                            <div className="truncate text-[11px] text-muted">
                              {candidate.workspacePath}
                            </div>
                          )}
                        </div>
                        {busyKey === key ? (
                          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-muted" />
                        ) : (
                          <Plus className="h-3.5 w-3.5 shrink-0 text-muted" />
                        )}
                      </button>
                    );
                  })}
                </div>
              )}
              {selectedRootId !== props.host.rootId && remoteNextCursor && (
                <div className="flex justify-center pt-1">
                  <button
                    type="button"
                    disabled={loadingMoreRemote}
                    onClick={() => void loadMoreRemoteAgents()}
                    className="h-7 rounded-[7px] bg-card px-3 text-[11px] font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40"
                  >
                    {loadingMoreRemote ? props.tr('Loading…') : props.tr('Load more')}
                  </button>
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </ModalDialog>
  );
}

function CollapsibleThought(props: {
  text: string;
  defaultOpen?: boolean;
  tr: (key: string) => string;
}) {
  const [open, setOpen] = useState(Boolean(props.defaultOpen));
  return (
    <div className="rounded-[10px] bg-card px-3 py-2 text-xs">
      <button
        type="button"
        onClick={() => setOpen((cur) => !cur)}
        className="flex items-center gap-1.5 font-medium text-muted hover:text-ink"
      >
        <ChevronRight className={`h-3.5 w-3.5 transition-transform ${open ? 'rotate-90' : ''}`} />
        <span>{props.tr('Reasoning')}</span>
      </button>
      {open && (
        <div className="mt-2 max-h-60 overflow-y-auto whitespace-pre-wrap text-secondary">
          {props.text}
        </div>
      )}
    </div>
  );
}

function InteractionCard(props: {
  record: InteractionRecord;
  disabled: boolean;
  onRespond: (answer: InteractionAnswer) => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const req = props.record.request;
  const [answers, setAnswers] = useState<(string | null)[]>(() =>
    req.kind === 'question' ? req.questions.map(() => null) : [],
  );

  if (req.kind === 'question') {
    return (
      <div className="space-y-3 rounded-[12px] bg-card p-3.5">
        {req.questions.map((q, qi) => (
          <div key={q.question} className="space-y-1.5">
            <div className="text-[13px] font-medium text-ink">{q.question}</div>
            <div className="flex flex-wrap gap-1.5">
              {q.options.map((opt) => {
                const selected = answers[qi] === opt.label;
                return (
                  <button
                    key={opt.label}
                    type="button"
                    disabled={props.disabled}
                    onClick={() =>
                      setAnswers((prev) => prev.map((v, idx) => (idx === qi ? opt.label : v)))
                    }
                    className={`min-h-[34px] rounded-[8px] px-3 py-1.5 text-xs transition-colors disabled:opacity-40 ${
                      selected
                        ? 'bg-action font-medium text-on-action'
                        : 'bg-panel text-secondary hover:bg-card-raised hover:text-ink'
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>
        ))}
        <div className="flex justify-end">
          <button
            type="button"
            disabled={props.disabled}
            onClick={() => props.onRespond({ kind: 'question', answers })}
            className="h-11 rounded-[8px] bg-action px-4 text-xs font-medium text-on-action hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-8 md:px-3.5"
          >
            {props.tr('Submit')}
          </button>
        </div>
      </div>
    );
  }

  const model = describeApproval(req, props.tr);

  return (
    <div className="space-y-2.5 rounded-[12px] bg-card p-3.5">
      <div className="flex items-start gap-2.5">
        <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-warning" />
        <div className="min-w-0 flex-1 space-y-1.5">
          <div className="text-[13px] font-medium text-ink">{model.title}</div>
          {model.command && (
            <pre className="overflow-x-auto rounded-[8px] bg-panel px-2.5 py-1.5 font-mono text-xs whitespace-pre-wrap break-all text-ink">
              {model.command}
            </pre>
          )}
          {model.cwd && (
            <div className="font-mono text-[11px] break-all text-muted">
              {props.tr('Directory')}: {model.cwd}
            </div>
          )}
          {model.detailLines.length > 0 && (
            <ul className="space-y-0.5 text-xs text-secondary">
              {model.detailLines.map((line, i) => (
                <li key={`${i}:${line}`} className="break-words">
                  {line}
                </li>
              ))}
            </ul>
          )}
          {model.reason && <div className="text-xs break-words text-muted">{model.reason}</div>}
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-end gap-2">
        {model.deny && (
          <button
            type="button"
            disabled={props.disabled}
            onClick={() => props.onRespond(model.deny!.answer)}
            className="h-11 rounded-[8px] bg-panel px-3.5 text-xs font-medium text-ink hover:bg-card-raised disabled:opacity-40 md:h-8 md:px-3"
          >
            {model.deny.label}
          </button>
        )}
        {model.secondaryAllow && (
          <button
            type="button"
            disabled={props.disabled}
            onClick={() => props.onRespond(model.secondaryAllow!.answer)}
            className="h-11 rounded-[8px] bg-panel px-3.5 text-xs font-medium text-ink hover:bg-card-raised disabled:opacity-40 md:h-8 md:px-3"
          >
            {model.secondaryAllow.label}
          </button>
        )}
        {model.primaryAllow && (
          <button
            type="button"
            disabled={props.disabled}
            onClick={() => props.onRespond(model.primaryAllow!.answer)}
            className="h-11 rounded-[8px] bg-action px-3.5 text-xs font-medium text-on-action hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-8 md:px-3"
          >
            {model.primaryAllow.label}
          </button>
        )}
      </div>
    </div>
  );
}

function NewConversationDialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  rpc: MakaWebRpcClient;
  models: AgentModelChoice[];
  workspaces: WorkspaceOption[];
  onCreated: (session: AgentSession) => void;
  onOffline: (code?: HostOfflineError['code']) => void;
  tr: (key: string) => string;
}) {
  const [kind, setKind] = useState<'agent' | 'room'>('agent');
  const [title, setTitle] = useState('');
  const [workspaceKey, setWorkspaceKey] = useState('');
  const [roles, setRoles] = useState<RoleSummary[]>([]);
  const [roleSlug, setRoleSlug] = useState('');
  const [modelKey, setModelKey] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    if (props.open) {
      setTitle('');
      setRoleSlug('');
      setError('');
      setWorkspaceKey((prev) => prev || props.workspaces[0]?.key || '');
      setModelKey((prev) => prev || backendKey(props.models[0]?.selection) || '');
    }
  }, [props.open, props.workspaces, props.models]);

  useEffect(() => {
    if (!props.open) return;
    let active = true;
    const workspace = props.workspaces.find((w) => w.key === workspaceKey) ?? props.workspaces[0];
    void props.rpc
      .agentQuery('roles', { workspace: workspace?.selection ?? null })
      .then((res) => {
        if (!active) return;
        setRoles(
          res.roles.filter((item) => !item.overridden && item.availability.kind === 'available'),
        );
      })
      .catch(() => {
        if (active) setRoles([]);
      });
    return () => {
      active = false;
    };
  }, [props.open, props.rpc, props.workspaces, workspaceKey]);

  const selectRole = (slug: string) => {
    setRoleSlug(slug);
    if (!slug) return; // Honest clear: keep applied model selection.
    const role = roles.find((item) => item.slug === slug);
    const targetBackend = role?.backendDisplay?.backend ?? null;
    if (targetBackend) {
      const targetKey = backendKey(targetBackend);
      if (props.models.some((choice) => backendKey(choice.selection) === targetKey)) {
        setModelKey(targetKey);
      }
    }
  };

  const selectModel = (nextKey: string) => {
    setModelKey(nextKey);
    const activeRole = roles.find((item) => item.slug === roleSlug);
    const targetBackend = activeRole?.backendDisplay?.backend ?? null;
    if (targetBackend && backendKey(targetBackend) !== nextKey) {
      setRoleSlug('');
    }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const workspace = props.workspaces.find((w) => w.key === workspaceKey) ?? props.workspaces[0];
    if (!workspace) {
      setError(props.tr('No workspace available on this computer.'));
      return;
    }
    const role = kind === 'agent' ? (roles.find((item) => item.slug === roleSlug) ?? null) : null;
    const modelChoice =
      props.models.find((m) => backendKey(m.selection) === modelKey) ?? props.models[0] ?? null;
    const targetWorkspace: AgentWorkspaceSelection =
      role?.workspace === 'worktree' &&
      (workspace.selection.kind === 'directory' || workspace.selection.kind === 'project')
        ? { kind: 'isolated_git', path: workspace.selection.path }
        : workspace.selection;
    setBusy(true);
    setError('');
    try {
      const res = await props.rpc.agentMutate('create', {
        incognito: false,
        kind,
        role: role?.slug ?? null,
        roleLocation: role?.location ?? null,
        backend:
          kind === 'room' || role?.backendDisplay?.backend
            ? null
            : (modelChoice?.selection ?? null),
        automaticTitle: kind === 'agent' && !title.trim(),
        tools: null,
        title:
          title.trim() ||
          (kind === 'room'
            ? props.tr('New room')
            : (role?.name ?? props.tr('New conversation'))),
        labels: [],
        workspace: targetWorkspace,
      });
      if (res.kind !== 'created') {
        setError(('reason' in res && res.reason) || props.tr('Could not create conversation.'));
        return;
      }
      props.onCreated(res.session);
    } catch (cause) {
      if (cause instanceof HostOfflineError) {
        props.onOffline(cause.code);
        return;
      }
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalDialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={props.tr('New conversation')}
      closeLabel={props.tr('Close')}
      dismissOnBackdrop={false}
    >
      <form onSubmit={(e) => void submit(e)} className="space-y-4">
        <div className="grid grid-cols-2 gap-1 rounded-[10px] border border-line bg-surface p-1">
          <button
            type="button"
            onClick={() => setKind('agent')}
            className={`rounded-[7px] py-2 text-[13px] font-medium transition-colors md:py-1.5 ${kind === 'agent' ? 'bg-floating text-ink shadow-xs' : 'text-muted hover:text-ink'}`}
          >
            {props.tr('Agent')}
          </button>
          <button
            type="button"
            onClick={() => setKind('room')}
            className={`rounded-[7px] py-2 text-[13px] font-medium transition-colors md:py-1.5 ${kind === 'room' ? 'bg-floating text-ink shadow-xs' : 'text-muted hover:text-ink'}`}
          >
            {props.tr('Room')}
          </button>
        </div>

        <label className="block space-y-1.5">
          <span className="block text-xs font-medium text-secondary">{props.tr('Title')}</span>
          <input
            type="text"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            placeholder={props.tr('Optional')}
            className="h-11 w-full rounded-[10px] border border-line bg-panel px-3 text-[13px] text-ink placeholder:text-muted focus:border-accent focus:outline-none md:h-9"
          />
        </label>

        {props.workspaces.length > 0 && (
          <label className="block space-y-1.5">
            <span className="block text-xs font-medium text-secondary">
              {props.tr('Workspace')}
            </span>
            <select
              value={workspaceKey}
              onChange={(e) => setWorkspaceKey(e.target.value)}
              className="h-11 w-full rounded-[10px] border border-line bg-panel px-2.5 text-[13px] text-ink focus:border-accent focus:outline-none md:h-9"
            >
              {props.workspaces.map((ws) => (
                <option key={ws.key} value={ws.key}>
                  {ws.label}
                </option>
              ))}
            </select>
          </label>
        )}

        {kind === 'agent' && roles.length > 0 && (
          <label className="block space-y-1.5">
            <span className="block text-xs font-medium text-secondary">{props.tr('Role')}</span>
            <select
              value={roleSlug}
              onChange={(e) => selectRole(e.target.value)}
              className="h-11 w-full rounded-[10px] border border-line bg-panel px-2.5 text-[13px] text-ink focus:border-accent focus:outline-none md:h-9"
            >
              <option value="">{props.tr('None')}</option>
              {roles.map((role) => (
                <option key={`${role.location}:${role.slug}`} value={role.slug}>
                  {[
                    role.name,
                    role.permissions === 'read_only'
                      ? props.tr('Read-only')
                      : role.permissions === 'workspace_write'
                        ? props.tr('Workspace write')
                        : null,
                    role.workspace === 'worktree' ? props.tr('Worktree') : null,
                  ]
                    .filter(Boolean)
                    .join(' · ')}
                </option>
              ))}
            </select>
          </label>
        )}

        {kind === 'agent' && props.models.length > 0 && (
          <label className="block space-y-1.5">
            <span className="block text-xs font-medium text-secondary">{props.tr('Model')}</span>
            <select
              value={modelKey}
              onChange={(e) => selectModel(e.target.value)}
              className="h-11 w-full rounded-[10px] border border-line bg-panel px-2.5 text-[13px] text-ink focus:border-accent focus:outline-none md:h-9"
            >
              {props.models.map((choice) => {
                const key = backendKey(choice.selection);
                return (
                  <option key={key} value={key}>
                    {choice.label}
                  </option>
                );
              })}
            </select>
          </label>
        )}

        {error && (
          <div
            role="alert"
            className="rounded-[10px] border border-line bg-panel px-3 py-2 text-[13px] text-danger"
          >
            {error}
          </div>
        )}

        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={() => props.onOpenChange(false)}
            className="h-11 rounded-[8px] px-3.5 text-[13px] font-medium text-secondary hover:bg-floating-raised hover:text-ink md:h-9"
          >
            {props.tr('Cancel')}
          </button>
          <button
            type="submit"
            disabled={busy}
            className="h-11 rounded-[8px] bg-action px-4 text-[13px] font-medium text-on-action hover:bg-action-hover disabled:bg-pressed disabled:text-muted md:h-9"
          >
            {busy ? props.tr('Creating…') : props.tr('Create')}
          </button>
        </div>
      </form>
    </ModalDialog>
  );
}
