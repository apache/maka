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
  formatCompactTime,
  mirrorPage,
  type MirrorApproval,
  type MirrorMessage,
  type MirrorProjects,
  type MirrorSessions,
  type MirrorTranscript,
  type MirroredSession,
  type SessionRef,
} from '@shared/makaServer';
import { ArrowLeft, Folder, MessageSquare } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Markdown } from '../components/Markdown';
import type { MakaServerApi, ServerHostEntry } from '../lib/api';

const MAX_CONFLICT_RETRIES = 2;

export function MirrorView(props: {
  api: MakaServerApi;
  host: ServerHostEntry;
  selectedSession: SessionRef | null;
  onSelectSession: (ref: SessionRef | null) => void;
  onReconnectLive?: () => void;
  tr: (key: string, params?: Record<string, string | number>) => string;
}) {
  const reader = useMemo(() => props.api.mirrorReader(), [props.api]);
  const [projects, setProjects] = useState<MirrorProjects['projects']>([]);
  const [projectFilter, setProjectFilter] = useState<{
    projectId: string;
    name: string;
    repoIdentity: string | null;
  } | null>(null);
  const [sessions, setSessions] = useState<MirroredSession[]>([]);
  const [sessionsCursor, setSessionsCursor] = useState<unknown | null>(null);
  const [listSyncedAt, setListSyncedAt] = useState<number | null>(null);
  const [listBusy, setListBusy] = useState(false);
  const [listError, setListError] = useState('');

  const [messages, setMessages] = useState<MirrorMessage[]>([]);
  const [approvals, setApprovals] = useState<MirrorApproval[]>([]);
  const [transcriptTitle, setTranscriptTitle] = useState('');
  const [transcriptSyncedAt, setTranscriptSyncedAt] = useState<number | null>(null);
  const [transcriptCursor, setTranscriptCursor] = useState<unknown | null>(null);
  const [transcriptBusy, setTranscriptBusy] = useState(false);
  const [transcriptError, setTranscriptError] = useState('');

  const listGen = useRef(0);
  const transcriptGen = useRef(0);

  // Reset project filter when switching computers.
  useEffect(() => {
    setProjectFilter(null);
  }, [props.host.rootId]);

  useEffect(() => {
    let active = true;
    void reader({ kind: 'projects' })
      .then((reply) => {
        if (active && reply.kind === 'ready') {
          setProjects((reply.value as MirrorProjects).projects);
        }
      })
      .catch(() => {
        // Projects filter is optional; sessions list handles errors directly.
      });
    return () => {
      active = false;
    };
  }, [reader, props.host.rootId]);

  const loadSessions = async (more: boolean, cursorArg: unknown | null) => {
    const id = ++listGen.current;
    setListBusy(true);
    setListError('');
    try {
      let next = more ? cursorArg : undefined;
      let attempt = 0;
      let result: Awaited<ReturnType<typeof mirrorPage>> | null = null;
      while (attempt <= MAX_CONFLICT_RETRIES) {
        result = await mirrorPage(reader, {
          kind: 'sessions',
          rootId: props.host.rootId,
          repoIdentity: projectFilter?.repoIdentity ?? undefined,
          cursor: next ?? undefined,
        });
        if (id !== listGen.current) return;
        if (result.reply.kind !== 'changed') break;
        next = undefined;
        attempt++;
      }
      if (!result || id !== listGen.current) return;
      if (result.reply.kind === 'too_large') {
        setListError(props.tr('A message exceeds the mirror page limit.'));
        return;
      }
      if (result.reply.kind !== 'ready') return;
      const value = result.reply.value as MirrorSessions;
      const coverage = value.coverage.find((c) => c.rootId === props.host.rootId);
      setListSyncedAt(coverage?.lastSyncedAtMs ?? null);
      const items = projectFilter
        ? value.sessions.filter((s) => s.projectId === projectFilter.projectId)
        : value.sessions;
      setSessionsCursor(value.nextCursor);
      setSessions((prev) =>
        more && !result!.restarted && attempt === 0 ? [...prev, ...items] : items,
      );
    } catch (cause) {
      if (id === listGen.current) {
        setListError(
          cause instanceof Error
            ? cause.message
            : props.tr('Could not load offline conversations.'),
        );
      }
    } finally {
      if (id === listGen.current) setListBusy(false);
    }
  };

  useEffect(() => {
    setSessions([]);
    setSessionsCursor(null);
    void loadSessions(false, null);
  }, [reader, props.host.rootId, projectFilter]);

  const loadTranscript = async (ref: SessionRef, more: boolean, cursorArg: unknown | null) => {
    const id = ++transcriptGen.current;
    setTranscriptBusy(true);
    setTranscriptError('');
    try {
      let next = more ? cursorArg : undefined;
      let attempt = 0;
      let result: Awaited<ReturnType<typeof mirrorPage>> | null = null;
      while (attempt <= MAX_CONFLICT_RETRIES) {
        result = await mirrorPage(reader, {
          kind: 'transcript',
          rootId: ref.rootId,
          sessionId: ref.sessionId,
          cursor: next ?? undefined,
        });
        if (id !== transcriptGen.current) return;
        if (result.reply.kind !== 'changed') break;
        next = undefined;
        attempt++;
      }
      if (!result || id !== transcriptGen.current) return;
      if (result.reply.kind === 'too_large') {
        setTranscriptError(props.tr('A message exceeds the mirror page limit.'));
        return;
      }
      if (result.reply.kind !== 'ready') return;
      const value = result.reply.value as MirrorTranscript;
      setTranscriptTitle(value.title);
      setTranscriptSyncedAt(value.lastSyncedAtMs);
      setApprovals(value.pendingApprovals);
      setTranscriptCursor(value.nextCursor);
      setMessages((prev) =>
        more && !result!.restarted && attempt === 0 ? [...prev, ...value.messages] : value.messages,
      );
    } catch (cause) {
      if (id === transcriptGen.current) {
        setTranscriptError(
          cause instanceof Error
            ? cause.message
            : props.tr('Could not load offline conversations.'),
        );
      }
    } finally {
      if (id === transcriptGen.current) setTranscriptBusy(false);
    }
  };

  const activeSession = props.selectedSession;
  useEffect(() => {
    if (!activeSession) {
      setMessages([]);
      setApprovals([]);
      setTranscriptTitle('');
      setTranscriptSyncedAt(null);
      setTranscriptCursor(null);
      setTranscriptError('');
      return;
    }
    setMessages([]);
    setApprovals([]);
    setTranscriptTitle('');
    setTranscriptSyncedAt(null);
    setTranscriptCursor(null);
    setTranscriptError('');
    void loadTranscript(activeSession, false, null);
  }, [reader, activeSession?.rootId, activeSession?.sessionId]);

  const hostProjects = useMemo(
    () =>
      projects.flatMap((group) => group.checkouts).filter((c) => c.rootId === props.host.rootId),
    [projects, props.host.rootId],
  );

  const showTranscriptMobile = Boolean(activeSession);

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 overflow-hidden">
      {/* Conversation list column */}
      <section
        className={`${showTranscriptMobile ? 'hidden lg:flex' : 'flex'} h-full w-full flex-col border-line bg-panel lg:w-[290px] lg:shrink-0 lg:border-r`}
      >
        <header className="flex h-12 shrink-0 items-center justify-between gap-2 px-4">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className={`h-2 w-2 shrink-0 rounded-full ${props.host.online ? 'bg-success' : 'bg-muted/60'}`}
            />
            <h2 className="truncate text-[14px] font-semibold text-ink">
              {props.host.displayName}
            </h2>
          </div>
          {listSyncedAt !== null && (
            <span className="shrink-0 text-xs text-muted">
              {props.tr('Synced {time}', { time: formatCompactTime(listSyncedAt) })}
            </span>
          )}
        </header>

        {hostProjects.length > 0 && (
          <div className="flex shrink-0 gap-1.5 overflow-x-auto border-b border-line px-3 py-2">
            <button
              type="button"
              onClick={() => setProjectFilter(null)}
              className={`shrink-0 rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${!projectFilter ? 'bg-raised text-ink' : 'text-muted hover:bg-surface hover:text-ink'}`}
            >
              {props.tr('All projects')}
            </button>
            {hostProjects.map((checkout) => {
              const active = projectFilter?.projectId === checkout.projectId;
              return (
                <button
                  key={checkout.projectId}
                  type="button"
                  onClick={() => setProjectFilter(checkout)}
                  className={`inline-flex shrink-0 items-center gap-1 rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${active ? 'bg-raised text-ink' : 'text-muted hover:bg-surface hover:text-ink'}`}
                >
                  <Folder className="h-3 w-3" />
                  <span>{checkout.name}</span>
                </button>
              );
            })}
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-y-auto p-2">
          {listError && (
            <div role="alert" className="mb-2 rounded-lg bg-card px-3 py-2 text-[13px] text-danger">
              {listError}
            </div>
          )}

          {sessions.length === 0 && !listBusy && !listError && (
            <div className="px-3 py-8 text-center text-[13px] text-muted">
              {props.tr('No mirrored conversations yet.')}
            </div>
          )}

          <div className="space-y-0.5">
            {sessions.map((session) => {
              const selected =
                activeSession?.rootId === session.rootId &&
                activeSession?.sessionId === session.sessionId;
              return (
                <button
                  key={`${session.rootId}:${session.sessionId}`}
                  type="button"
                  onClick={() =>
                    props.onSelectSession({
                      rootId: session.rootId,
                      sessionId: session.sessionId,
                      kind: session.kind,
                    })
                  }
                  className={`flex w-full items-center gap-2.5 rounded-[8px] px-2.5 py-2 text-left transition-colors ${selected ? 'bg-card-raised font-medium text-ink' : 'text-secondary hover:bg-card hover:text-ink'}`}
                >
                  <MessageSquare className="h-3.5 w-3.5 shrink-0 text-muted" />
                  <span className="truncate text-[13.5px]">{session.title}</span>
                </button>
              );
            })}
          </div>

          {sessionsCursor !== null && (
            <div className="px-1 pt-2">
              <button
                type="button"
                disabled={listBusy}
                onClick={() => void loadSessions(true, sessionsCursor)}
                className="w-full rounded-lg bg-card px-3 py-2 text-xs font-medium text-secondary transition-colors hover:bg-card-raised hover:text-ink disabled:opacity-40 md:py-1.5"
              >
                {props.tr('Load more')}
              </button>
            </div>
          )}
        </div>
      </section>

      {/* Transcript reading column */}
      <section
        className={`${showTranscriptMobile ? 'flex' : 'hidden lg:flex'} h-full min-w-0 flex-1 flex-col bg-panel`}
      >
        {!activeSession ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
            <div className="text-[15px] font-medium text-ink">{props.host.displayName}</div>
            <div className="text-xs text-muted">
              {props.host.online ? props.tr('Online') : props.tr('Offline')}
              {listSyncedAt !== null &&
                ` · ${props.tr('Synced {time}', { time: formatCompactTime(listSyncedAt) })}`}
            </div>
          </div>
        ) : (
          <>
            <header className="flex min-h-12 shrink-0 items-center justify-between gap-3 px-2 py-1.5 md:h-12 md:px-4 md:py-0">
              <div className="flex min-w-0 items-center gap-1 md:gap-2">
                <button
                  type="button"
                  onClick={() => props.onSelectSession(null)}
                  aria-label={props.tr('Back')}
                  className="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-lg text-muted hover:bg-card hover:text-ink lg:hidden"
                >
                  <ArrowLeft className="h-4 w-4" />
                </button>
                <div className="min-w-0">
                  <h2 className="truncate text-[14px] font-semibold text-ink">
                    {transcriptTitle || activeSession.sessionId}
                  </h2>
                  <div className="truncate text-[11px] text-muted sm:hidden">
                    {props.host.online ? props.tr('Read-only mirror') : props.tr('Offline')}
                    {transcriptSyncedAt !== null && ` · ${formatCompactTime(transcriptSyncedAt)}`}
                  </div>
                </div>
              </div>
              <div className="hidden shrink-0 items-center gap-2 text-xs text-muted sm:flex">
                <span>{props.host.displayName}</span>
                {transcriptSyncedAt !== null && (
                  <>
                    <span>·</span>
                    <span>
                      {props.tr('Synced {time}', { time: formatCompactTime(transcriptSyncedAt) })}
                    </span>
                  </>
                )}
              </div>
            </header>

            <div className="min-h-0 flex-1 overflow-y-auto px-5 py-6">
              <div className="mx-auto w-full max-w-[760px] space-y-5">
                {transcriptError && (
                  <div
                    role="alert"
                    className="rounded-lg bg-card px-3.5 py-2.5 text-[13px] text-danger"
                  >
                    {transcriptError}
                  </div>
                )}

                {approvals.length > 0 && (
                  <div className="rounded-[12px] bg-card p-3.5">
                    <div className="mb-2 flex items-center gap-1.5 text-xs font-semibold text-ink">
                      <span className="h-1.5 w-1.5 rounded-full bg-warning" />
                      <span>{props.tr('Pending approvals')}</span>
                    </div>
                    <div className="space-y-2">
                      {approvals.map((approval) => (
                        <div key={approval.requestId} className="text-[13px]">
                          <div className="text-ink">{approval.summary}</div>
                          <div className="text-xs text-muted">
                            {formatCompactTime(approval.createdAtMs)}
                          </div>
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                {messages.map((message) => {
                  const isUser = message.role === 'user';
                  const isOther = !isUser && message.role !== 'assistant';
                  return (
                    <article
                      key={message.messageId}
                      className={
                        isUser
                          ? 'ml-auto max-w-[85%] rounded-[16px] bg-card px-4 py-2.5'
                          : 'space-y-1.5'
                      }
                    >
                      {isOther && (
                        <div className="text-xs text-muted">
                          {message.role}
                          {message.createdAtMs !== null &&
                            ` · ${formatCompactTime(message.createdAtMs)}`}
                        </div>
                      )}
                      {isUser ? (
                        <div className="whitespace-pre-wrap text-[14px] leading-[1.6] text-ink">
                          {message.bodyText}
                        </div>
                      ) : (
                        <Markdown
                          content={message.bodyText}
                          copyLabel={props.tr('Copy')}
                          copiedLabel={props.tr('Copied')}
                        />
                      )}
                    </article>
                  );
                })}

                {transcriptCursor !== null && (
                  <div>
                    <button
                      type="button"
                      disabled={transcriptBusy}
                      onClick={() => void loadTranscript(activeSession, true, transcriptCursor)}
                      className="rounded-lg bg-card px-3.5 py-2 text-xs font-medium text-secondary hover:bg-card-raised hover:text-ink disabled:opacity-40 md:py-1.5"
                    >
                      {props.tr('Load more')}
                    </button>
                  </div>
                )}
              </div>
            </div>

            <footer className="shrink-0 px-4 pt-2.5 pb-[max(0.75rem,env(safe-area-inset-bottom))] md:px-5 md:py-3">
              <div className="mx-auto w-full max-w-[760px]">
                <div className="flex min-h-10 items-center justify-between gap-3 rounded-[10px] bg-card px-3.5 py-2 text-[13px] text-muted">
                  <span className="truncate">
                    {props.host.revokedAtMs !== null
                      ? props.tr('{computer} access was revoked — read-only mirror', {
                          computer: props.host.displayName,
                        })
                      : props.host.online
                        ? props.tr('Read-only mirror')
                        : props.tr('{computer} is offline', { computer: props.host.displayName })}
                  </span>
                  {props.host.online &&
                    props.host.revokedAtMs === null &&
                    props.onReconnectLive && (
                      <button
                        type="button"
                        onClick={props.onReconnectLive}
                        className="shrink-0 rounded-[8px] bg-action px-3 py-1 text-xs font-medium text-on-action hover:bg-action-hover"
                      >
                        {props.tr('Reconnect')}
                      </button>
                    )}
                </div>
              </div>
            </footer>
          </>
        )}
      </section>
    </div>
  );
}
