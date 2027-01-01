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
  effect,
  keymap,
  platform,
  Scroll,
  signal,
  Storage,
  Text,
  View,
  windowSize,
  type InputRef,
  type ScrollRef,
  type ViewRef,
} from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type {
  AgentCreated,
  AgentRoomMember,
  AgentRoomMessage,
  AgentSendDelivery,
  AgentSendResult,
  AgentSession,
  QuoteRef,
  StageActiveContext,
} from '../../../../packages/plugin-sdk/src/index.js';
import { buildStageContextPayload } from './stage/resources';
import { hasOpenModalSurface } from './ModalDialog';
import {
  promptHistoryDirections,
  stepPromptHistory,
  touchPromptHistoryCursor,
  type PromptHistoryCursor,
} from './promptHistory';
import { rememberUsedRole, type RoleSummary } from './roleSettingsState';
import {
  useHost,
  loadDraft,
  saveDraft,
  reserveSend,
  confirmSend,
  recoverSend,
  retrySend,
  dismissSend,
  restoreSend,
  pendingSends,
  type SendOperation,
  type Output,
} from './host';
import { createAttachmentDraft } from './attachmentDraft';
import { draftWriteQueue } from './draftWriteQueue';
import { projectComposerAttachments } from './composerSession';
import { createComposerPaste } from './composerPaste';
import { DraftAttachments, type AttachmentFilePreview } from './Attachments';
import type { ImagePreview } from './ImageThumbnail';
import { RichInput } from './RichInput';
import type { ComposerEditor } from './ComposerEditor';
import { Icon } from './Icon';
import { RoomHomeLabel, roomRoleAccess } from './RoomAgentLabels';
import { RoomAvatar } from './RoomAvatar';
import { isObservationCancelled } from './text';
import {
  AnimatedOverlay,
  Button,
  COMPOSER_CORNER,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  actionPressColorOf,
  darkBackground,
  floatingSurfaceStyle,
  layeredColor,
  resolveActionFocusStyle,
  resolveComposerFieldStyle,
  resolveComposerIconSlotStyle,
  resolveComposerTrayStyle,
  resolveControlFocusStyle,
  resolveOnSolidColor,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const ROOM_COMPOSER_COLUMN_STYLE = {
  width: '100%' as const,
  maxWidth: 960,
  alignSelf: 'center' as const,
  paddingHorizontal: 24,
};
const COMPOSER_EASE_OUT = [0.16, 1, 0.3, 1] as const;
import { tr } from './locale';
import {
  appendRoomPrompt,
  buildRoomMentionChoices,
  effectiveRoomDeliveryTargets,
  extractInlineMentionIds,
  extractInlineRoleMentions,
  formatInlineMention,
  formatInlineRoleMention,
  formatRoomPreviewText,
  formatRoomQuote,
  mergeRoomMentions,
  normalizeRestoredRoomDraft,
  planReplyAutoMention,
  replaceInlineRoleMention,
  roomAuthorMember,
  roomDefaultResponderCandidates,
  roomMemberId,
  roomSessionId,
  roomMentionAt,
  roomResult,
  stripInlineMention,
  visibleRoomExtraMentions,
  workspaceTailName,
  type RoomMentionChoice,
} from './roomMessage';
import { ComposerShelf, ComposerShelfRow } from './Feedback';
import { LoadingIndicator } from './Loading';
import { motionEnabled } from './roomMotion';

export type RoomComposerPromptAction = {
  text?: string;
  quotes?: QuoteRef[];
  files?: readonly { readonly name: string; readonly mime: string; readonly data: Uint8Array }[];
  mode: 'insert' | 'send';
};

export type RoomComposerHandle = {
  flush(): Promise<void>;
  flushBackground(): void;
  flushForLeave(): Promise<void>;
  hasUnsavedDraft(): boolean;
  mention(id: string): void;
  reply(message: AgentRoomMessage): void;
  deliverPrompt(action: RoomComposerPromptAction): boolean;
  focus(): void;
};

type MentionSection = 'all' | 'members' | 'roles' | 'rooms' | 'others';

function choiceSection(entry: RoomMentionChoice): MentionSection {
  if (entry.kind === 'all') return 'all';
  if (entry.kind === 'role') return 'roles';
  if (entry.kind === 'room') return 'rooms';
  return entry.isMember ? 'members' : 'others';
}

export function RoomComposer(props: {
  title?(): string;
  guest?: Output<'agent', 'joinedRooms'>['rooms'][number];
  sessionId: string;
  workspacePath?(): string | undefined;
  activeStageContext?(sessionId: string): StageActiveContext | null;
  members(): readonly AgentRoomMember[];
  defaultResponder?(): string | null;
  onSetDefaultResponder?(memberSessionId: string | null): Promise<void>;
  waitingMembers?(): readonly AgentRoomMember[];
  promptHistory?(): readonly string[];
  streamError?(): string;
  retryStream?(): void;
  name(id: string): string;
  avatarId?(id: string): string | undefined;
  resolveNames(ids: string[]): Promise<void>;
  message(id: string): AgentRoomMessage | undefined;
  searchSessions(query: string): Promise<AgentSession[]>;
  openAgent(id: string): void;
  posted(): Promise<void>;
  /** Shows the message being sent in the timeline until the Host has posted it. */
  sending?(message: AgentRoomMessage | null): void;
  preview(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  attach(handle: RoomComposerHandle | null): void;
}) {
  const host = useHost();
  const guest = props.guest;
  const client = guest ? null : host.session(props.sessionId);
  const draftKey = guest && 'maka.room.draft.' + guest.membershipId;
  const draftQueueKey = draftKey ?? props.sessionId;
  const text = signal('');
  // Manual explicit mentions in addition to inline [@Title](maka://session/<id>) tokens.
  const extraMentions = signal<string[]>([]);
  // Mention automatically added for the active reply target, kept separate so cancelling
  // or switching replies never leaves stale recipients behind or drops manual mentions.
  const replyAutoMention = signal<string | null>(null);
  const replyTo = signal<string | null>(null);
  const replyQuote = signal<AgentRoomMessage | null>(null);
  const delivery = signal<AgentSendDelivery>('steer');
  const ready = signal(false);
  const busy = signal(false);
  // The Host owns a reserved send while the room post settles; the composer stays editable.
  const confirming = signal(false);
  const error = signal('');
  const pending = signal<SendOperation | null>(null);
  const choosing = signal(false);
  const query = signal('');
  const choices = signal<AgentSession[]>([]);
  const roles = signal<RoleSummary[]>([]);
  const inlineRoles = computed(() =>
    text().includes('maka://role/') ? extractInlineRoleMentions(text()) : [],
  );
  const activeRoles = computed(
    () =>
      new Map(
        props
          .members()
          .filter((member) => !member.unavailable && !member.archived && member.roleSlug)
          .map((member) => [member.roleSlug!, member] as const),
      ),
  );
  const createsFullAccessAgent = computed(
    () =>
      !guest &&
      inlineRoles().some((slug) => {
        if (activeRoles().has(slug)) return false;
        const role = roles().find((item) => !item.overridden && item.slug === slug);
        return !role || role.permissions === 'inherit';
      }),
  );
  const choice = signal(0);
  const searching = signal(false);
  const selection = signal({ start: 0, end: 0 });
  const dismissedAt = signal<number | null>(null);
  const historyCursor = signal<PromptHistoryCursor | null>(null);
  const editor = signal<ComposerEditor | null>(null);
  const editorFocused = signal(false);
  const searchField = signal<InputRef | null>(null);
  const searchFocused = signal(false);
  const composerCard = signal<ViewRef | null>(null);
  const defaultPickerOpen = signal(false);
  const defaultResponderAnchor = signal<ViewRef | null>(null);
  const settingDefaultResponder = signal(false);
  let alive = true;
  let revision = 0;
  let dirty = false;
  let saving: Promise<void> | null = null;
  let posting: Promise<void> | null = null;
  let searchGeneration = 0;
  let pickerScroll: ScrollRef | undefined;
  let pickerScrollY = 0;
  let pickerViewportHeight = 0;
  const rowBounds = new Map<string, { y: number; height: number }>();

  const describe = (reason: unknown) => (reason instanceof Error ? reason.message : String(reason));
  const attachments =
    client &&
    createAttachmentDraft({
      sessionId: props.sessionId,
      client,
      changed,
      focus: () => editor()?.focus(),
    });
  const projection = attachments && projectComposerAttachments(attachments, host);
  const pasteOwner = projection && {
    sessionId: props.sessionId,
    draft: text,
    editable: () => ready() && !busy() && pending() === null,
    attachments: projection,
  };
  const paste =
    pasteOwner &&
    createComposerPaste({
      owner: () => pasteOwner,
      active: () => true,
      editor,
      selection,
      composing: () => editor()?.composing() ?? false,
      dismiss: () => dismissPicker(),
    });

  // Manual mentions only (inline tokens + explicit extra chips), kept separate from replyAutoMention in persisted drafts.
  const manualMentions = () =>
    mergeRoomMentions({
      text: text(),
      extraMentions: extraMentions(),
      replyAutoMention: null,
      selfSessionId: props.sessionId,
    });

  // Effective outgoing mentions merged at the send boundary: manual mentions + active replyAutoMention.
  const effectiveMentions = () =>
    mergeRoomMentions({
      text: text(),
      extraMentions: extraMentions(),
      replyAutoMention: replyAutoMention(),
      selfSessionId: props.sessionId,
    });

  const visibleExtraMentions = () =>
    visibleRoomExtraMentions({
      text: text(),
      extraMentions: extraMentions(),
      replyAutoMention: replyAutoMention(),
      selfSessionId: props.sessionId,
    });

  const draftSnapshot = () => ({
    text: text(),
    mentions: manualMentions(),
    replyTo: replyTo(),
    replyAutoMention: replyTo() ? replyAutoMention() : null,
  });

  function enqueueCurrentDraft(onFailure?: (reason: unknown) => void): Promise<void> {
    if (!ready() || !dirty) return draftWriteQueue.drain(host, draftQueueKey);
    dirty = false;
    const edit = draftSnapshot();
    if (draftKey) {
      const serialized =
        edit.text || edit.replyTo || edit.mentions.length || edit.replyAutoMention
          ? JSON.stringify(edit)
          : null;
      return draftWriteQueue
        .enqueue(host, draftQueueKey, {
          baseRevision: 0,
          edit: serialized,
          save: async (_rev, nextRaw) => {
            if (nextRaw !== null) await Storage.setItem(draftKey, nextRaw);
            else await Storage.removeItem(draftKey);
            return nextRaw;
          },
          onError: (reason) => {
            if (alive) dirty = true;
            onFailure?.(reason);
          },
        })
        .then(() => draftWriteQueue.drain(host, draftQueueKey));
    }
    const files = attachments!.snapshot();
    const payload = { ...edit, ...files };
    return draftWriteQueue
      .enqueue(host, draftQueueKey, {
        baseRevision: revision,
        edit: payload,
        save: (rev, nextEdit) => saveDraft(client!, rev, nextEdit),
        savedRevision: (saved) => saved.revision,
        onSaved: (saved) => {
          revision = saved.revision;
          if (!alive) return;
          attachments!.saved(files);
        },
        onError: (reason) => {
          if (alive) dirty = true;
          onFailure?.(reason);
        },
      })
      .then(() => draftWriteQueue.drain(host, draftQueueKey));
  }

  function changed() {
    dirty = true;
    if (ready()) {
      void enqueueCurrentDraft((reason) => {
        if (alive) error.set(describe(reason));
      }).catch(() => {});
    }
  }

  function flushBackground(): void {
    if (!ready() || !dirty) return;
    void enqueueCurrentDraft((reason) => {
      if (alive) error.set(describe(reason));
    }).catch(() => {});
  }

  function flush(): Promise<void> {
    if (saving) return saving;
    if (!ready()) return Promise.resolve();
    if (
      !dirty &&
      !draftWriteQueue.hasPending(host, draftQueueKey) &&
      !draftWriteQueue.hasFailed(host, draftQueueKey)
    ) {
      return Promise.resolve();
    }
    saving = enqueueCurrentDraft().finally(() => {
      saving = null;
    });
    return saving;
  }

  let hydrationPending = false;
  const hydrateRestoredDraft = async () => {
    hydrationPending = true;
    const messageId = replyTo();
    if (messageId && !props.message(messageId) && replyQuote()?.id !== messageId) {
      const history = await host.query('agent', 'history', {
        sessionId: props.sessionId,
        position: { kind: 'message', messageId },
      });
      if (history.kind !== 'room') throw new Error('Expected Room history.');
      if (alive && replyTo() === messageId)
        replyQuote.set(history.page.items.find((message) => message.id === messageId) ?? null);
    }
    if (!alive) return;
    hydrationPending = false;
    void attachments?.start();
  };

  const restore = async () => {
    if (draftKey) {
      const loaded = await draftWriteQueue.load<string | null, string | null>(
        host,
        draftQueueKey,
        () => Storage.getItem(draftKey),
      );
      if (!alive) return;
      const raw =
        loaded.kind === 'loaded' && loaded.failedEdit !== undefined
          ? loaded.failedEdit
          : loaded.saved;
      if (raw) applyText(JSON.parse(raw));
      if (loaded.kind === 'loaded' && loaded.failedEdit !== undefined) {
        dirty = true;
        error.set(describe(loaded.failedError));
      }
      ready.set(true);
    } else {
      const [loaded, operations] = await Promise.all([
        draftWriteQueue.load<
          Awaited<ReturnType<typeof loadDraft>>,
          ReturnType<typeof draftSnapshot> & ReturnType<NonNullable<typeof attachments>['snapshot']>
        >(host, draftQueueKey, () => loadDraft(client!)),
        pendingSends(client!),
      ]);
      if (!alive) return;
      const draft = loaded.saved;
      const restoredDraft =
        loaded.kind === 'loaded' && loaded.failedEdit ? loaded.failedEdit : draft;
      batch(() => {
        applyDraft(draft);
        if (loaded.kind === 'loaded' && loaded.failedEdit) {
          applyText(loaded.failedEdit);
          attachments!.restore(loaded.failedEdit.attachments);
          dirty = true;
          error.set(describe(loaded.failedError));
        }
        pending.set(operations[0] ?? null);
        ready.set(true);
      });
      const pendingDraft = operations[0]?.correlation.draft;
      const restoredMentionIds = mergeRoomMentions({
        text: restoredDraft.text,
        extraMentions: [
          ...(restoredDraft.mentions ?? []),
          ...(pendingDraft?.mentions ?? []),
          ...(pendingDraft?.replyAutoMention ? [pendingDraft.replyAutoMention] : []),
        ],
        replyAutoMention: restoredDraft.replyAutoMention ?? null,
        selfSessionId: props.sessionId,
      });
      void props.resolveNames(restoredMentionIds).catch(() => {});
    }
    await hydrateRestoredDraft();
  };
  function applyText(draft: {
    text: string;
    mentions?: string[];
    replyTo?: string | null;
    replyAutoMention?: string | null;
  }) {
    const nextReplyTo = draft.replyTo ?? null;
    const normalized = normalizeRestoredRoomDraft({
      text: draft.text,
      mentions: draft.mentions,
      replyTo: nextReplyTo,
      replyAutoMention: draft.replyAutoMention,
      selfSessionId: props.sessionId,
    });
    const knownReply = nextReplyTo
      ? (props.message(nextReplyTo) ?? (replyQuote()?.id === nextReplyTo ? replyQuote() : null))
      : null;
    text.set(draft.text);
    extraMentions.set(normalized.extraMentions);
    replyAutoMention.set(normalized.replyAutoMention);
    replyTo.set(nextReplyTo);
    replyQuote.set(knownReply);
  }

  void restore().catch((reason) => {
    if (alive) error.set(describe(reason));
  });

  const addExtraMention = (id: string) => {
    if (id === props.sessionId) return;
    const inline = extractInlineMentionIds(text()).includes(id);
    batch(() => {
      if (replyAutoMention() === id) replyAutoMention.set(null);
      if (!inline && !extraMentions().includes(id)) {
        extraMentions.set([...extraMentions(), id]);
      }
    });
    changed();
  };

  const removeMention = (id: string) => {
    const stripped = stripInlineMention(text(), id);
    batch(() => {
      if (stripped !== text()) text.set(stripped);
      extraMentions.set(extraMentions().filter((value) => value !== id));
      if (replyAutoMention() === id) replyAutoMention.set(null);
    });
    changed();
  };

  const formatRoomPromptBlock = (action: RoomComposerPromptAction): string => {
    const parts = action.quotes?.map(formatRoomQuote) ?? [];
    if (action.text?.trim()) parts.push(action.text.trim());
    return parts.join('\n\n');
  };

  const handle: RoomComposerHandle = {
    flush: () => posting ?? flush(),
    flushBackground: () => {
      if (!posting) flushBackground();
    },
    flushForLeave: () => {
      if (posting) return posting;
      flushBackground();
      return Promise.resolve();
    },
    hasUnsavedDraft: () =>
      dirty ||
      saving !== null ||
      posting !== null ||
      draftWriteQueue.hasFailed(host, draftQueueKey),
    mention(id) {
      if (!ready() || busy() || pending()) return;
      addExtraMention(id);
      editor()?.focus();
    },
    reply(message) {
      if (!ready() || busy() || pending()) return;
      const sender = roomAuthorMember(message, Boolean(guest));
      const eligibleSender =
        sender && (!guest || props.members().some((member) => roomMemberId(member) === sender))
          ? sender
          : null;
      batch(() => {
        replyTo.set(message.id);
        replyQuote.set(message);
        replyAutoMention.set(
          planReplyAutoMention({
            sender: eligibleSender,
            selfSessionId: props.sessionId,
            text: text(),
            extraMentions: extraMentions(),
          }),
        );
      });
      changed();
      editor()?.focus();
    },
    deliverPrompt(action) {
      if (!attachments || !ready() || busy() || pending() !== null) return false;
      const incoming = formatRoomPromptBlock(action);
      const fileList = action.files ?? [];
      if (!incoming && fileList.length === 0) return false;
      const existing = text();
      const hasExistingDraft =
        existing.trim().length > 0 ||
        attachments.files().length > 0 ||
        replyTo() !== null ||
        effectiveMentions().length > 0;
      const hasRecipientMention =
        extractInlineMentionIds(incoming).length > 0 ||
        extractInlineRoleMentions(incoming).length > 0;
      if (fileList.length > 0) {
        attachments.observeIntake(
          attachments.client.beginIntake({
            kind: 'paste',
            uris: [],
            files: fileList.map((f) => ({ name: f.name, mime: f.mime, data: f.data })),
          }),
        );
      }
      if (incoming) {
        text.set(appendRoomPrompt(existing, incoming));
        changed();
      }
      // Only auto-send in a Room when the incoming payload explicitly addresses a member/role,
      // carries no unattached draft state, and the composer can send immediately; otherwise stage
      // it in the focused composer so the user can @-mention the target Room participant safely.
      if (
        action.mode === 'send' &&
        !hasExistingDraft &&
        fileList.length === 0 &&
        hasRecipientMention &&
        !createsFullAccessAgent() &&
        canSend()
      ) {
        void send();
      } else {
        editor()?.focus();
      }
      return true;
    },
    focus() {
      editor()?.focus();
    },
  };
  let roleWatch: { close(): Promise<void> } | null = null;
  void (async () => {
    if (guest) return;
    let reconnects = 0;
    while (alive) {
      let stream: Awaited<ReturnType<typeof host.subscribe<'agent', 'watchRoles'>>> | null = null;
      let retry = false;
      try {
        stream = await host.subscribe('agent', 'watchRoles', { sessionId: props.sessionId });
        if (!alive) return;
        roleWatch = stream;
        for (;;) {
          const snapshot = await stream.next();
          if (!alive) return;
          if (snapshot === null) {
            retry = reconnects < 5;
            break;
          }
          reconnects = 0;
          roles.set(snapshot.roles);
        }
      } catch (reason) {
        if (!alive) return;
        if (isObservationCancelled(reason) && reconnects < 5) {
          retry = true;
        } else {
          try {
            const initial = await host.query('agent', 'roles', { sessionId: props.sessionId });
            if (alive) roles.set(initial.roles);
          } catch {
            // Leave role suggestions empty if the roles catalog is unavailable.
          }
          return;
        }
      } finally {
        if (roleWatch === stream) roleWatch = null;
        await stream?.close().catch(() => {});
      }
      if (!retry) return;
      const delay = 250 * 2 ** reconnects;
      reconnects += 1;
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
  })();

  props.attach(handle);
  cleanup(() => {
    if (!posting) flushBackground();
    alive = false;
    searchGeneration++;
    void roleWatch?.close().catch(() => {});
    roleWatch = null;
    props.attach(null);
  });

  const refreshPending = async () => {
    if (!client) return;
    const operations = await pendingSends(client);
    if (alive) pending.set(operations[0] ?? null);
  };

  function applyDraft(draft: Awaited<ReturnType<typeof loadDraft>>) {
    batch(() => {
      revision = draft.revision;
      applyText(draft);
      delivery.set('steer');
      attachments!.restore(draft.attachments);
    });
  }

  const reloadDraft = async () => {
    // Typing kept during a failed confirm must be saved before the reload reads the draft back.
    await flush();
    const draft = await loadDraft(client!);
    draftWriteQueue.clear(host, draftQueueKey);
    if (alive) applyDraft(draft);
  };

  const accept = async (reply: unknown, reload = true, submittedGuestDraft?: string) => {
    const result = roomResult<AgentSendResult>(reply);
    if (result.kind !== 'posted')
      throw new Error(result.kind === 'rejected' ? result.reason : result.kind);
    if (guest) {
      if (
        submittedGuestDraft === undefined ||
        JSON.stringify(draftSnapshot()) === submittedGuestDraft
      ) {
        batch(() => applyText({ text: '' }));
        dirty = true;
        await flush();
      }
    } else if (reload) await reloadDraft();
    if (!alive) return;
    batch(() => {
      pending.set(null);
      error.set('');
    });
    await props.posted();
    if (reload) editor()?.focus();
  };

  const pendingRoleSessions = new Map<string, { id: string; title: string }>();

  const materializeRoleMentions = async () => {
    const slugs = inlineRoles();
    if (slugs.length === 0) return;
    let nextText = text();
    const commitDraft = () => {
      if (nextText !== text()) {
        text.set(nextText);
        dirty = true;
      }
    };
    const activeBySlug = activeRoles();
    const catalog = roles();
    for (const slug of slugs) {
      const existing = activeBySlug.get(slug);
      if (existing) {
        pendingRoleSessions.delete(slug);
        const id = roomMemberId(existing);
        nextText = replaceInlineRoleMention(
          nextText,
          slug,
          id,
          existing.rootId ? props.name(id) : existing.title,
        );
        commitDraft();
        continue;
      }
      let spawned = pendingRoleSessions.get(slug);
      if (!spawned) {
        let role = catalog.find((item) => !item.overridden && item.slug === slug);
        if (!role) {
          const detail = await host.query('agent', 'role', { slug, sessionId: props.sessionId });
          role = detail?.summary;
        }
        if (!role) {
          throw new Error(tr('Role not found: {slug}', { slug }));
        }
        const wsPath = props.workspacePath?.();
        const workspace =
          role.workspace === 'worktree' && wsPath
            ? ({ kind: 'isolated_git', path: wsPath } as const)
            : ({ kind: 'session', sessionId: props.sessionId } as const);
        const created = roomResult<AgentCreated>(
          (
            await host.control('create', {
              kind: 'agent',
              homeRoom: { kind: 'local', roomSessionId: props.sessionId },
              title: role.name,
              labels: [],
              role: role.slug,
              roleLocation: role.location,
              workspace,
            })
          ).reply,
        );
        if (created.kind !== 'created') {
          throw new Error(created.reason ?? created.kind);
        }
        spawned = { id: created.session.id, title: created.session.title || role.name };
        pendingRoleSessions.set(slug, spawned);
      }
      roomResult(
        (
          await host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'add_members',
              memberSessionIds: [spawned.id],
            },
          })
        ).reply,
      );
      pendingRoleSessions.delete(slug);
      rememberUsedRole(slug, host.rootId);
      nextText = replaceInlineRoleMention(nextText, slug, spawned.id, spawned.title);
      commitDraft();
    }
  };

  const postGuest = async () => {
    await flush();
    const submittedDraft = JSON.stringify(draftSnapshot());
    const { reply } = await host.control('roomPost', {
      sessionId: props.sessionId,
      text: text(),
      mentions: effectiveMentions(),
      replyTo: replyTo(),
    });
    await accept(reply, true, submittedDraft);
  };

  const send = async () => {
    if (!canSend()) return;
    busy.set(true);
    error.set('');
    const outgoing = (): AgentRoomMessage => ({
      id: 'sending',
      sequence: 0,
      at: Date.now(),
      author: guest
        ? {
            kind: 'guest_human',
            membershipId: guest.membershipId,
            displayName:
              props.members().find((m) => m.sessionId === `guest_human_${guest.membershipId}`)
                ?.title || guest.name,
          }
        : { kind: 'human' },
      content: { text: text(), attachments: [] },
      replyTo: replyTo(),
      mentions: [],
      deliveries: [],
    });
    // Attachment-only messages stay in the composer until posted: their preview needs Host copies.
    const show = () => {
      if (text().trim()) props.sending?.(outgoing());
    };
    show();
    try {
      if (!client) {
        posting = postGuest();
        await posting;
        return;
      }
      const postHost = async () => {
        await materializeRoleMentions();
        show();
        await flush();
        const stageContext = buildStageContextPayload(
          props.activeStageContext?.(props.sessionId) ?? null,
        );
        const id = await reserveSend(client, revision, {
          delivery: delivery(),
          ...(stageContext ? { stageContext } : {}),
        });
        // Reserving consumed the saved draft, so the composer can clear and take the next
        // message while the Host prepares delivery.
        await reloadDraft();
        if (!alive) {
          await confirmSend(client, id);
          return;
        }
        batch(() => {
          confirming.set(true);
          busy.set(false);
        });
        editor()?.focus();
        await accept((await confirmSend(client, id)).reply, false);
      };
      posting = postHost();
      await posting;
    } catch (reason) {
      if (alive) error.set(describe(reason));
      await refreshPending();
    } finally {
      posting = null;
      if (alive) {
        batch(() => {
          busy.set(false);
          confirming.set(false);
        });
        props.sending?.(null);
      }
    }
  };

  const recover = async () => {
    const original = pending();
    if (!client || !original || busy()) return;
    busy.set(true);
    error.set('');
    try {
      if (original.abandoned) {
        const id = await retrySend(client, original.id, { delivery: delivery() });
        await accept((await confirmSend(client, id)).reply);
        return;
      }
      const reply = await recoverSend(client, original.id);
      const receipt = reply.receipt;
      const result =
        receipt.kind === 'recorded' &&
        receipt.outcome.kind === 'returned' &&
        receipt.outcome.result.kind === 'success'
          ? (receipt.outcome.result.value as AgentSendResult)
          : null;
      if (result?.kind === 'posted') await accept(reply);
      else if (
        receipt.kind === 'recorded' &&
        (receipt.outcome.kind === 'not_executed' || result?.kind === 'rejected')
      ) {
        const id = await retrySend(client, original.id, { delivery: delivery() });
        await accept((await confirmSend(client, id)).reply);
      } else roomResult(reply);
    } catch (reason) {
      if (alive) error.set(describe(reason));
    } finally {
      await refreshPending();
      if (alive) busy.set(false);
    }
  };

  // The composer cleared when the Host reserved the send, so a failed message goes back
  // into the editor, merged with anything typed since.
  const editPending = async () => {
    const original = pending();
    if (!client || !original || busy()) return;
    busy.set(true);
    try {
      await flush();
      const draft = await restoreSend(client, original.id, revision);
      draftWriteQueue.clear(host, draftQueueKey);
      if (!alive) return;
      applyDraft(draft);
      await refreshPending();
      if (!alive) return;
      const restoredReplyId = replyTo();
      if (
        restoredReplyId &&
        !props.message(restoredReplyId) &&
        replyQuote()?.id !== restoredReplyId
      ) {
        await hydrateRestoredDraft();
        if (!alive) return;
      }
      error.set('');
      editor()?.focus();
    } catch (reason) {
      if (alive) error.set(describe(reason));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const removePending = async () => {
    const original = pending();
    if (!client || !original || busy()) return;
    busy.set(true);
    try {
      await dismissSend(client, original.id);
      await refreshPending();
      error.set('');
    } catch (reason) {
      if (alive) error.set(describe(reason));
    } finally {
      if (alive) busy.set(false);
    }
  };

  const rawTypedMention = () => roomMentionAt(text(), selection());
  const typedMention = () => {
    const token = rawTypedMention();
    if (!token) return null;
    if (dismissedAt() !== null && dismissedAt() === token.start) return null;
    return token;
  };
  const pickerMode = computed<'inline' | 'search' | null>((previous) => {
    if (choosing()) return 'search';
    // A pointer press on a suggestion can blur the editor before onPress selects it.
    return typedMention() && (editorFocused() || previous === 'inline') ? 'inline' : null;
  });
  const pickerOpen = () => pickerMode() !== null;
  const pickerQuery = computed(() => (choosing() ? query() : (typedMention()?.query ?? '')));

  effect(() => {
    const raw = rawTypedMention();
    if (dismissedAt() !== null && (!raw || raw.start !== dismissedAt())) {
      dismissedAt.set(null);
    }
  });

  const dismissPicker = () => {
    const raw = rawTypedMention();
    batch(() => {
      choosing.set(false);
      query.set('');
      if (raw) dismissedAt.set(raw.start);
    });
  };

  const cancelPicker = () => {
    const restoreFocus = choosing();
    dismissPicker();
    if (restoreFocus) editor()?.focus();
  };

  effect(() => {
    const opened = pickerOpen();
    const needle = pickerQuery();
    const generation = ++searchGeneration;
    choice.set(0);
    // Sessions are filtered by the Host, unlike local members and roles.
    choices.set([]);
    if (!opened || guest) {
      searching.set(false);
      pickerScrollY = 0;
      pickerViewportHeight = 0;
      rowBounds.clear();
      return;
    }
    searching.set(true);
    void props
      .searchSessions(needle)
      .then((items) => {
        if (alive && generation === searchGeneration) choices.set(items);
      })
      .catch((reason) => {
        if (alive && generation === searchGeneration) error.set(describe(reason));
      })
      .finally(() => {
        if (alive && generation === searchGeneration) searching.set(false);
      });
  });

  const visibleChoices = (): RoomMentionChoice[] =>
    buildRoomMentionChoices({
      roomId: props.sessionId,
      members: props.members(),
      name: props.name,
      sessions: choices(),
      roles: roles(),
      alreadyMentioned: new Set(effectiveMentions()),
      alreadyMentionedRoles: new Set(inlineRoles()),
      query: pickerQuery(),
      allLabel: tr('All room members'),
      allKeywords: tr('room.mention_all_keywords')
        .split(',')
        .map((item) => item.trim().toLowerCase())
        .filter(Boolean),
    });
  const capturePickerEnter = computed(() => searching() || visibleChoices().length > 0);

  effect(() => {
    const len = visibleChoices().length;
    if (len === 0) choice.set(0);
    else if (choice() >= len) choice.set(len - 1);
  });

  const moveChoice = (delta: -1 | 1) => {
    const list = visibleChoices();
    if (list.length === 0) return;
    const next = Math.max(0, Math.min(choice() + delta, list.length - 1));
    choice.set(next);
    const target = list[next];
    if (!target || !pickerScroll || pickerViewportHeight <= 0) return;
    const bounds = rowBounds.get(target.id);
    if (!bounds) return;
    if (bounds.y < pickerScrollY) {
      pickerScroll.scrollTo({ y: bounds.y, animated: false });
    } else if (bounds.y + bounds.height > pickerScrollY + pickerViewportHeight) {
      pickerScroll.scrollTo({
        y: bounds.y + bounds.height - pickerViewportHeight,
        animated: false,
      });
    }
  };

  const selectChoice = async (entry: RoomMentionChoice) => {
    const token = choosing() ? null : typedMention();
    const current = text();
    const inserted =
      entry.kind === 'all'
        ? entry.ids.map((id) => formatInlineMention(id, props.name(id))).join('')
        : entry.kind === 'role'
          ? formatInlineRoleMention(entry.slug, entry.title)
          : formatInlineMention(entry.id, entry.title, entry.kind);

    if (token) {
      const sep = token.start > 0 && !/\s/.test(current[token.start - 1]!) ? ' ' : '';
      const replaced = await editor()?.replaceRange({
        expectedText: current,
        expectedSelection: selection(),
        start: token.start,
        end: token.end,
        text: sep + inserted,
      });
      if (!replaced) return;
    } else if (entry.kind === 'all') {
      const sep = current.length > 0 && !/\s$/.test(current) ? ' ' : '';
      text.set(current + sep + inserted);
    } else {
      const sel = selection();
      if (sel.start >= 0 && sel.start <= current.length && sel.end <= current.length) {
        const before = current.slice(0, sel.start);
        const after = current.slice(sel.end);
        const sep = before.length > 0 && !/\s$/.test(before) ? ' ' : '';
        text.set(before + sep + inserted + after);
      } else {
        const sep = current.length > 0 && !/\s$/.test(current) ? ' ' : '';
        text.set(current + sep + inserted);
      }
    }
    batch(() => {
      choosing.set(false);
      query.set('');
      dismissedAt.set(null);
    });
    changed();
    editor()?.focus();
  };

  effect(() => {
    const cursor = historyCursor();
    if (cursor !== null && text() !== cursor.text) {
      historyCursor.set(null);
    }
  });

  const stepHistory = (direction: -1 | 1) => {
    const node = editor();
    if (
      !node ||
      !ready() ||
      busy() ||
      pending() !== null ||
      pickerOpen() ||
      hasOpenModalSurface() ||
      node.composing()
    )
      return;
    const entries = props.promptHistory?.() ?? [];
    const next = stepPromptHistory(entries, historyCursor(), text(), direction);
    if (!next) return;
    const caret = next.text.length;
    const trailingMention = roomMentionAt(next.text, { start: caret, end: caret });
    batch(() => {
      choosing.set(false);
      query.set('');
      dismissedAt.set(trailingMention ? trailingMention.start : null);
      text.set(next.text);
      selection.set({ start: caret, end: caret });
      historyCursor.set(next.cursor);
    });
    changed();
  };

  effect(() => {
    const node = editor();
    if (!node || !ready() || busy() || pending() !== null || pickerOpen() || hasOpenModalSurface())
      return;
    const entries = props.promptHistory?.() ?? [];
    const dirs = promptHistoryDirections(entries, historyCursor(), text(), selection());
    const cleanups: (() => void)[] = [];
    if (dirs.up) cleanups.push(node.bindKey('up', () => stepHistory(-1), { repeat: true }));
    if (dirs.down) cleanups.push(node.bindKey('down', () => stepHistory(1), { repeat: true }));
    return () => {
      for (const stop of cleanups) stop();
    };
  });

  effect(() => {
    const node = editor();
    if (!node || pickerMode() !== 'inline') return;
    const cleanups = [
      node.bindKey('down', () => moveChoice(1)),
      node.bindKey('up', () => moveChoice(-1)),
      node.bindKey('tab', () => {
        const item = visibleChoices()[choice()];
        if (item) void selectChoice(item);
      }),
      ...(capturePickerEnter()
        ? [
            node.bindKey('enter', () => {
              const item = visibleChoices()[choice()];
              if (item) void selectChoice(item);
            }),
          ]
        : []),
    ];
    return () => {
      for (const stop of cleanups) stop();
    };
  });

  effect(() => {
    if (!searchFocused() || !choosing()) return;
    const cleanups = [
      keymap.bind('down', () => moveChoice(1), { when: 'always' }),
      keymap.bind('up', () => moveChoice(-1), { when: 'always' }),
      keymap.bind(
        'tab',
        () => {
          const item = visibleChoices()[choice()];
          if (item) void selectChoice(item);
        },
        { when: 'always' },
      ),
      keymap.bind('escape', cancelPicker, { when: 'always' }),
    ];
    return () => {
      for (const stop of cleanups) stop();
    };
  });

  const defaultResponderCandidates = computed(() =>
    roomDefaultResponderCandidates(props.members(), props.sessionId),
  );
  const activeDefaultResponder = () => {
    const id = props.defaultResponder?.() ?? null;
    if (!id) return null;
    return defaultResponderCandidates().some((member) => roomMemberId(member) === id) ? id : null;
  };
  const defaultResponderOverridden = () =>
    activeDefaultResponder() !== null &&
    (effectiveMentions().length > 0 || inlineRoles().length > 0 || replyTo() !== null);

  const openPicker = () => {
    const next = !choosing();
    batch(() => {
      choosing.set(next);
      query.set('');
      dismissedAt.set(null);
      if (next) defaultPickerOpen.set(false);
    });
  };

  const toggleDefaultPicker = () => {
    const next = !defaultPickerOpen();
    batch(() => {
      defaultPickerOpen.set(next);
      if (next) {
        choosing.set(false);
        query.set('');
      }
    });
  };

  const chooseDefaultResponder = async (memberSessionId: string | null) => {
    if (!props.onSetDefaultResponder || settingDefaultResponder()) return;
    defaultPickerOpen.set(false);
    if (memberSessionId === (props.defaultResponder?.() ?? null)) return;
    settingDefaultResponder.set(true);
    error.set('');
    try {
      await props.onSetDefaultResponder(memberSessionId);
    } catch (reason) {
      if (alive) error.set(describe(reason));
    } finally {
      if (alive) settingDefaultResponder.set(false);
    }
  };

  const hasBusyTarget = () => {
    const memberMap = new Map(props.members().map((m) => [roomMemberId(m), m.activity]));
    return effectiveRoomDeliveryTargets({
      mentions: effectiveMentions(),
      inlineRoles: inlineRoles(),
      replyTo: replyTo(),
      defaultResponder: activeDefaultResponder(),
    }).some((id) => memberMap.get(id) === 'working');
  };

  const duplicateTitles = () => {
    const counts = new Map<string, number>();
    for (const row of visibleChoices()) {
      if (row.kind === 'agent' || row.kind === 'room') {
        const key = `${row.kind}:${row.title}`;
        counts.set(key, (counts.get(key) ?? 0) + 1);
      }
    }
    return counts;
  };

  const attachmentBlock = () => attachments?.blocked() ?? null;
  const attachmentWarning = () => {
    const block = attachmentBlock();
    return block?.kind === 'draft' ? block.message : '';
  };
  const canSend = () =>
    ready() &&
    !busy() &&
    !confirming() &&
    pending() === null &&
    attachmentBlock() === null &&
    (Boolean(text().trim()) || Boolean(attachments?.ids().length));

  const streamError = () => props.streamError?.() ?? '';
  const waiting = () => props.waitingMembers?.() ?? [];
  const hasFailure = () => Boolean(streamError() || error() || pending());
  const hasAttachmentWarning = () => Boolean(attachmentWarning());
  const hasWaiting = () => waiting().length > 0;
  const showShelf = () =>
    hasFailure() || hasAttachmentWarning() || hasWaiting() || createsFullAccessAgent();
  const failureMessage = () =>
    error() || (pending() ? tr('Could not send to the room.') : streamError());
  // The Host restores only sends it knows did not post.
  const restorable = (operation: SendOperation) => {
    if (operation.abandoned) return true;
    const receipt = operation.receipt;
    if (receipt?.kind !== 'recorded') return false;
    if (receipt.outcome.kind === 'not_executed') return true;
    const value =
      receipt.outcome.kind === 'returned' && receipt.outcome.result.kind === 'success'
        ? (receipt.outcome.result.value as { kind?: string } | null)
        : null;
    return value?.kind === 'rejected';
  };
  const pendingPreview = () => {
    const draft = pending()?.correlation.draft;
    if (!draft) return '';
    const mentions = mergeRoomMentions({
      text: draft.text,
      extraMentions: draft.mentions ?? [],
      replyAutoMention: draft.replyAutoMention ?? null,
      selfSessionId: props.sessionId,
    })
      .map((id) => '@' + props.name(id))
      .join(' ');
    return [draft.text.trim(), mentions].filter(Boolean).join(' ');
  };
  const retryFailure = () => {
    if (pending()) {
      void recover();
      return;
    }
    if (error()) {
      const retryAction = !ready()
        ? restore()
        : hydrationPending
          ? hydrateRestoredDraft().then(() => flush())
          : flush();
      void retryAction
        .then(() => {
          if (alive) error.set('');
        })
        .catch((reason) => {
          if (alive) error.set(describe(reason));
        });
      return;
    }
    props.retryStream?.();
  };

  const lastPickerChoices = signal<RoomMentionChoice[]>([]);
  const lastPickerChoosing = signal(false);
  effect(() => {
    if (pickerOpen()) {
      lastPickerChoosing.set(choosing());
      lastPickerChoices.set(visibleChoices());
    }
  });
  const theme = () => useResolvedTheme();
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const inputStyle = () => ({
    fontSize: isTouchIdiom() ? 16 : FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : isTouchIdiom() ? 22 : 20,
  });
  const iconSlot = () => {
    const slot = resolveComposerIconSlotStyle(theme(), { touch: isTouchIdiom() });
    return {
      ...slot,
      minHeight: slot.height,
      paddingHorizontal: 0,
      paddingVertical: 0,
    };
  };
  const sendPressBg = () => {
    const t = theme();
    return t.terminal
      ? t.colors.pressed
      : actionPressColorOf(t.colors.actionHover, t.colors.onAction, t.dark);
  };
  const sendIconColor = () => {
    const t = theme();
    if (!canSend()) return t.colors.muted;
    return resolveOnSolidColor(t.colors.action, t).foreground;
  };
  const extraChipBg = () => theme().colors.surface;
  const extraChipHover = () =>
    layeredColor(extraChipBg(), theme().colors.text, 'hover', theme().dark, theme().highContrast);
  const extraChipPress = () =>
    layeredColor(extraChipBg(), theme().colors.text, 'press', theme().dark, theme().highContrast);
  const extraChipAccent = () =>
    resolveReadableToneAcross(
      theme().colors.accentText,
      [extraChipBg(), extraChipHover(), extraChipPress()],
      { dark: darkBackground(extraChipBg()), highContrast: theme().highContrast },
    );

  const shownChoosing = () => (pickerOpen() ? choosing() : lastPickerChoosing());
  const shownChoices = () => (pickerOpen() ? visibleChoices() : lastPickerChoices());

  return (
    <View
      style={{
        ...ROOM_COMPOSER_COLUMN_STYLE,
        gap: 6,
        paddingBottom: 13,
      }}
    >
      <AnimatedOverlay
        open={pickerOpen() && composerCard() !== null}
        anchor={composerCard()}
        placement="top"
        align="start"
        offset={8}
        margin={8}
        onPressOutside={() => dismissPicker()}
        onCancel={cancelPicker}
        onClosed={() => {
          if (!pickerOpen()) {
            lastPickerChoosing.set(false);
            lastPickerChoices.set([]);
          }
        }}
        accessibilityLabel={tr('Mention a session')}
        style={{
          ...floatingSurfaceStyle(theme()),
          width: Math.min(440, Math.max(240, windowSize().width - 32)),
          maxHeight: Math.min(380, Math.max(160, windowSize().height - 120)),
          padding: 4,
          gap: 2,
        }}
      >
        <If when={shownChoosing()}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 4,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
              marginBottom: 4,
            }}
          >
            <Icon name="search" size={14} color={theme().surfaces.floating.foregrounds.muted} />
            <Input
              ref={(node) => searchField.set(node)}
              onFocus={() => searchFocused.set(true)}
              onBlur={() => searchFocused.set(false)}
              autoFocus={!isTouchIdiom()}
              accessibilityLabel={tr('Search sessions…')}
              placeholder={tr('Search sessions…')}
              value={query()}
              onChange={({ value }) => query.set(value)}
              onSubmit={() => {
                const item = visibleChoices()[choice()];
                if (item) void selectChoice(item);
              }}
              style={{
                ...inputStyle(),
                color: theme().surfaces.floating.foregrounds.text,
                placeholderColor: theme().surfaces.floating.foregrounds.muted,
                flex: 1,
                paddingVertical: 4,
              }}
            />
          </View>
        </If>
        <If when={searching() && shownChoices().length === 0}>
          <View style={{ padding: 10 }}>
            <LoadingIndicator />
          </View>
        </If>
        <If when={shownChoices().length > 0}>
          <Scroll
            ref={(node) => {
              pickerScroll = node;
            }}
            style={{
              maxHeight: Math.min(310, Math.max(120, windowSize().height - 190)),
              minHeight: 0,
              flexShrink: 1,
              flexGrow: 0,
            }}
            contentStyle={{ gap: 2 }}
            onLayout={({ bounds }) => {
              pickerViewportHeight = bounds.size.height;
            }}
            onScroll={(event) => {
              pickerScrollY = event.offset.y;
              pickerViewportHeight = event.size.height;
            }}
          >
            <Each of={shownChoices()} key={(entry) => entry.id}>
              {(entry, index) => {
                const sectionHeader = () => {
                  const section = choiceSection(entry());
                  if (section === 'all') return null;
                  const prev = index() > 0 ? shownChoices()[index() - 1] : undefined;
                  if (prev && choiceSection(prev) === section) return null;
                  if (section === 'members') return tr('Room members');
                  if (section === 'roles') return tr('Roles');
                  if (section === 'rooms') return tr('Rooms');
                  return tr('Other conversations');
                };
                const roleMeta = () => {
                  const cur = entry();
                  if (cur.kind === 'agent') return cur.roleName ?? null;
                  if (cur.kind !== 'role') return null;
                  const parts = [roomRoleAccess(cur.permissions)];
                  if (cur.backendLabel) parts.push(cur.backendLabel);
                  if (cur.workspace === 'worktree') parts.push(tr('Worktree'));
                  if (parts.length === 1 && cur.description) parts.push(cur.description);
                  return parts.join(' · ');
                };
                const homeRoomTitle = () => {
                  const cur = entry();
                  return cur.kind === 'agent' ? cur.homeRoomTitle : null;
                };
                const duplicateWorkspace = () => {
                  const cur = entry();
                  if (cur.kind === 'all' || cur.kind === 'role' || !cur.workspacePath) return '';
                  return (duplicateTitles().get(`${cur.kind}:${cur.title}`) ?? 0) > 1
                    ? workspaceTailName(cur.workspacePath)
                    : '';
                };
                const activity = () => {
                  const cur = entry();
                  return cur.kind === 'agent' ? cur.activity : 'idle';
                };
                return (
                  <View
                    style={{ gap: 2 }}
                    onLayout={({ bounds }) => {
                      rowBounds.set(entry().id, {
                        y: bounds.origin.y,
                        height: bounds.size.height,
                      });
                    }}
                  >
                    <If when={sectionHeader() !== null}>
                      <Text
                        style={{
                          ...captionStyle(),
                          color: theme().surfaces.floating.foregrounds.muted,
                          paddingHorizontal: 10,
                          paddingTop: index() > 0 ? 6 : 4,
                        }}
                      >
                        {sectionHeader()!}
                      </Text>
                    </If>
                    <Button
                      surface="floating"
                      emphasis="quiet"
                      accessibilityLabel={entry().title}
                      accessibilityDescription={homeRoomTitle() ?? undefined}
                      onPress={() => void selectChoice(entry())}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 10,
                        paddingHorizontal: 10,
                        paddingVertical: 8,
                        borderRadius: resolveThemeNominalRadius(theme(), 8),
                        backgroundColor:
                          index() === choice()
                            ? theme().surfaces.floating.states.hover
                            : 'transparent',
                      }}
                      focusVisibleStyle={resolveControlFocusStyle(theme())}
                    >
                      <If
                        when={entry().kind === 'all'}
                        else={
                          <If
                            when={entry().kind === 'role'}
                            else={
                              <If
                                when={entry().kind === 'room'}
                                else={
                                  <RoomAvatar
                                    id={() => entry().id}
                                    name={() => entry().title}
                                    size={22}
                                    fontSize={FONT_SIZES.caption}
                                    sessionId={props.sessionId}
                                    avatarId={() => props.avatarId?.(entry().id)}
                                  />
                                }
                              >
                                <View
                                  style={{
                                    width: 22,
                                    height: 22,
                                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                                    backgroundColor: theme().colors.surface,
                                    borderWidth: theme().geometry.lineWidth,
                                    borderColor: theme().colors.line,
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                  }}
                                >
                                  <Icon name="symbol" size={12} color={theme().colors.secondary} />
                                </View>
                              </If>
                            }
                          >
                            <View
                              style={{
                                width: 22,
                                height: 22,
                                borderRadius: resolveThemeNominalRadius(theme(), 6),
                                backgroundColor: theme().colors.surface,
                                borderWidth: theme().geometry.lineWidth,
                                borderColor: theme().colors.line,
                                alignItems: 'center',
                                justifyContent: 'center',
                              }}
                            >
                              <Icon name="bot" size={12} color={theme().colors.accentText} />
                            </View>
                          </If>
                        }
                      >
                        <View
                          style={{
                            width: 22,
                            height: 22,
                            borderRadius: 11,
                            backgroundColor: theme().colors.accent,
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <Icon name="rooms" size={12} color={theme().colors.onAccent} />
                        </View>
                      </If>
                      <View style={{ flex: 1, minWidth: 0 }}>
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <Text
                            style={[
                              { ...bodyStyle(), color: theme().surfaces.floating.foregrounds.text },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {entry().title}
                          </Text>
                          <If when={Boolean(roleMeta())}>
                            <Text
                              style={[
                                {
                                  ...captionStyle(),
                                  color: theme().surfaces.floating.foregrounds.muted,
                                  flexShrink: 1,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {roleMeta()!}
                            </Text>
                          </If>
                        </View>
                        <If when={Boolean(duplicateWorkspace())}>
                          <Text
                            style={[
                              {
                                ...captionStyle(),
                                color: theme().surfaces.floating.foregrounds.muted,
                              },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {duplicateWorkspace()}
                          </Text>
                        </If>
                      </View>
                      <RoomHomeLabel title={homeRoomTitle} />
                      <If when={activity() !== 'idle'}>
                        <View
                          style={{
                            width: 7,
                            height: 7,
                            borderRadius: 4,
                            backgroundColor:
                              activity() === 'waiting'
                                ? theme().colors.warning
                                : theme().colors.accent,
                          }}
                        />
                      </If>
                    </Button>
                  </View>
                );
              }}
            </Each>
          </Scroll>
        </If>
        <If when={!searching() && shownChoices().length === 0}>
          <Text
            style={{
              ...captionStyle(),
              color: theme().surfaces.floating.foregrounds.muted,
              padding: 10,
            }}
          >
            {tr('No matching sessions')}
          </Text>
        </If>
      </AnimatedOverlay>

      <AnimatedOverlay
        open={defaultPickerOpen() && defaultResponderAnchor() !== null}
        anchor={defaultResponderAnchor()}
        placement="top"
        align="start"
        offset={8}
        margin={8}
        onPressOutside={() => defaultPickerOpen.set(false)}
        onCancel={() => {
          defaultPickerOpen.set(false);
          editor()?.focus();
        }}
        accessibilityLabel={tr('Default Agent')}
        style={{
          ...floatingSurfaceStyle(theme()),
          width: Math.min(280, Math.max(210, windowSize().width - 32)),
          maxHeight: Math.min(320, Math.max(160, windowSize().height - 120)),
          padding: 4,
          gap: 2,
        }}
      >
        <Text
          style={{
            ...captionStyle(),
            color: theme().surfaces.floating.foregrounds.muted,
            paddingHorizontal: 10,
            paddingTop: 4,
            paddingBottom: 2,
          }}
        >
          {tr('Default Agent')}
        </Text>
        <Button
          surface="floating"
          emphasis="quiet"
          testID="room-default-responder-option-none"
          accessibilityLabel={tr('No default Agent')}
          disabled={settingDefaultResponder()}
          onPress={() => void chooseDefaultResponder(null)}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-start',
            gap: 10,
            paddingHorizontal: 10,
            paddingVertical: 7,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            backgroundColor:
              activeDefaultResponder() === null
                ? theme().surfaces.floating.states.selected
                : 'transparent',
          }}
          hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
          activeStyle={{ backgroundColor: theme().surfaces.floating.states.press }}
          focusVisibleStyle={resolveControlFocusStyle(theme())}
        >
          <View
            style={{
              width: 22,
              height: 22,
              borderRadius: 11,
              backgroundColor: theme().colors.surface,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="close" size={11} color={theme().colors.muted} />
          </View>
          <Text
            style={[
              { ...bodyStyle(), color: theme().surfaces.floating.foregrounds.text, flex: 1 },
              { numberOfLines: 1 },
            ]}
          >
            {tr('No default Agent')}
          </Text>
          <If when={activeDefaultResponder() === null}>
            <Icon name="check" size={14} color={theme().surfaces.floating.foregrounds.accentText} />
          </If>
        </Button>
        <If when={defaultResponderCandidates().length > 0}>
          <View
            style={{
              height: theme().geometry.lineWidth,
              backgroundColor: theme().colors.lineSoft,
              marginVertical: 2,
              marginHorizontal: 6,
            }}
          />
          <Scroll
            style={{
              maxHeight: Math.min(220, Math.max(100, windowSize().height - 220)),
              minHeight: 0,
              flexShrink: 1,
              flexGrow: 0,
            }}
            contentStyle={{ gap: 2 }}
          >
            <Each of={defaultResponderCandidates()} key={roomMemberId}>
              {(member) => {
                const id = () => roomMemberId(member());
                const selected = () => activeDefaultResponder() === id();
                const subtitle = () =>
                  [member().roleName, member().backendLabel].filter(Boolean).join(' · ');
                return (
                  <Button
                    surface="floating"
                    emphasis="quiet"
                    testID={`room-default-responder-option-${id()}`}
                    accessibilityLabel={props.name(id())}
                    disabled={settingDefaultResponder()}
                    onPress={() => void chooseDefaultResponder(id())}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'flex-start',
                      gap: 10,
                      paddingHorizontal: 10,
                      paddingVertical: 7,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: selected()
                        ? theme().surfaces.floating.states.selected
                        : 'transparent',
                    }}
                    hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                    activeStyle={{ backgroundColor: theme().surfaces.floating.states.press }}
                    focusVisibleStyle={resolveControlFocusStyle(theme())}
                  >
                    <RoomAvatar
                      id={id}
                      name={() => props.name(id())}
                      size={22}
                      fontSize={FONT_SIZES.caption}
                      sessionId={props.sessionId}
                      avatarId={() => member().avatarId ?? props.avatarId?.(id())}
                    />
                    <View style={{ flex: 1, minWidth: 0 }}>
                      <Text
                        style={[
                          { ...bodyStyle(), color: theme().surfaces.floating.foregrounds.text },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {props.name(id())}
                      </Text>
                      <If when={Boolean(subtitle())}>
                        <Text
                          style={[
                            {
                              ...captionStyle(),
                              color: theme().surfaces.floating.foregrounds.muted,
                            },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {subtitle()}
                        </Text>
                      </If>
                    </View>
                    <If when={selected()}>
                      <Icon
                        name="check"
                        size={14}
                        color={theme().surfaces.floating.foregrounds.accentText}
                      />
                    </If>
                  </Button>
                );
              }}
            </Each>
          </Scroll>
        </If>
        <If when={defaultResponderCandidates().length === 0}>
          <Text
            style={{
              ...captionStyle(),
              color: theme().surfaces.floating.foregrounds.muted,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          >
            {tr('No members yet')}
          </Text>
        </If>
      </AnimatedOverlay>

      <View
        style={{
          flexShrink: 0,
          ...(showShelf() ? resolveComposerTrayStyle(theme(), COMPOSER_CORNER) : {}),
        }}
      >
        <If when={showShelf()}>
          <ComposerShelf inset={18}>
            <If when={createsFullAccessAgent()}>
              <ComposerShelfRow
                tone="warning"
                icon="sandboxOff"
                message={tr('This agent will run with full access.')}
                divided={hasFailure() || hasAttachmentWarning() || hasWaiting()}
              />
            </If>
            <If when={hasFailure()}>
              <ComposerShelfRow
                tone="danger"
                message={failureMessage()}
                detail={pending() ? pendingPreview() : undefined}
                divided={hasAttachmentWarning() || hasWaiting()}
                action={{
                  label: tr('Retry'),
                  primary: true,
                  disabled: busy(),
                  onPress: retryFailure,
                }}
                secondaryAction={
                  pending() && restorable(pending()!)
                    ? { label: tr('Edit'), disabled: busy(), onPress: () => void editPending() }
                    : undefined
                }
                onDismiss={
                  pending()
                    ? () => {
                        if (!busy()) void removePending();
                      }
                    : undefined
                }
                dismissLabel={tr('Dismiss message status')}
              />
            </If>
            <If when={hasAttachmentWarning()}>
              <ComposerShelfRow
                tone="warning"
                message={attachmentWarning()}
                divided={hasWaiting()}
              />
            </If>
            <If when={hasWaiting()}>
              <ComposerShelfRow
                tone="warning"
                message={tr('Waiting for your input', {
                  names: waiting()
                    .map((m) => m.title)
                    .join(', '),
                })}
                action={{
                  label: tr('Open to respond'),
                  primary: true,
                  onPress: () => {
                    const first = waiting()[0];
                    if (first) props.openAgent(roomMemberId(first));
                  },
                }}
              />
            </If>
          </ComposerShelf>
        </If>
        <View
          ref={(node) => composerCard.set(node)}
          style={{
            ...resolveComposerFieldStyle(theme(), {
              focused: editorFocused(),
              standalone: !showShelf(),
            }),
            borderRadius: resolveThemeNominalRadius(theme(), COMPOSER_CORNER),
            paddingHorizontal: 10,
            paddingTop: 11,
            paddingBottom: 10,
            gap: 8,
          }}
        >
          <If when={replyTo() !== null}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                marginHorizontal: 6,
                borderLeftWidth: 2,
                borderLeftColor: theme().colors.accent,
                paddingLeft: 10,
                paddingVertical: 2,
              }}
            >
              <Text
                style={[
                  { ...captionStyle(), color: theme().colors.secondary, flex: 1 },
                  { numberOfLines: 2 },
                ]}
              >
                {formatRoomPreviewText(
                  (props.message(replyTo()!) ?? replyQuote())?.content.text ?? '',
                ) || tr('View replied message')}
              </Text>
              <Button
                surface="sheet"
                emphasis="quiet"
                pressScale="icon"
                accessibilityLabel={tr('Cancel reply')}
                disabled={busy() || pending() !== null}
                onPress={() => {
                  batch(() => {
                    replyTo.set(null);
                    replyQuote.set(null);
                    replyAutoMention.set(null);
                  });
                  changed();
                }}
                style={{
                  width: isTouchIdiom() ? 32 : 24,
                  height: isTouchIdiom() ? 32 : 24,
                  minHeight: isTouchIdiom() ? 32 : 24,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Icon name="close" size={12} color={theme().colors.muted} />
              </Button>
            </View>
          </If>

          <If when={visibleExtraMentions().length > 0}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, paddingHorizontal: 6 }}>
              <Each of={visibleExtraMentions()} key={(id) => id}>
                {(id) => (
                  <Button
                    emphasis="bare"
                    accessibilityLabel={tr('Remove mention {name}', { name: props.name(id()) })}
                    disabled={busy() || pending() !== null}
                    onPress={() => removeMention(id())}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                      minHeight: 24,
                      paddingHorizontal: 8,
                      paddingVertical: 4,
                      borderRadius: resolveThemeNominalRadius(theme(), PILL),
                      backgroundColor: extraChipBg(),
                    }}
                    hoverStyle={{ backgroundColor: extraChipHover() }}
                    activeStyle={{ backgroundColor: extraChipPress() }}
                    focusVisibleStyle={resolveControlFocusStyle(theme())}
                  >
                    <RoomAvatar
                      id={id}
                      name={() => props.name(id())}
                      size={14}
                      fontSize={9}
                      sessionId={props.sessionId}
                      avatarId={() => props.avatarId?.(id())}
                    />
                    <Text style={{ ...captionStyle(), color: extraChipAccent() }}>
                      @{props.name(id())}
                    </Text>
                    <Icon name="close" size={12} color={theme().colors.muted} />
                  </Button>
                )}
              </Each>
            </View>
          </If>

          <If when={projection}>
            <View style={{ paddingHorizontal: 6 }}>
              <DraftAttachments
                draft={projection!}
                preview={props.preview}
                openAttachment={props.openAttachment}
              />
            </View>
          </If>
          <RichInput
            ref={(node) => editor.set(node)}
            testID="room-message-input"
            accessibilityLabel={tr('Message room')}
            value={text()}
            readonly={!ready() || busy() || pending() !== null}
            placeholder={
              props.title?.()
                ? tr('Message “{title}”…', { title: props.title() })
                : tr('Message this room…')
            }
            autoFocus={false}
            style={{ minHeight: bodyStyle().lineHeight, maxHeight: 200, paddingHorizontal: 6 }}
            onChange={({ value }) => {
              text.set(value);
              changed();
            }}
            onSelectionChange={(value) => {
              selection.set(value);
              historyCursor.set(touchPromptHistoryCursor(historyCursor(), text(), value));
            }}
            onOpenSessionReference={({ rootId, sessionId }) =>
              props.openAgent(roomSessionId(sessionId, rootId))
            }
            onSubmit={() => {
              const candidate = pickerOpen() ? visibleChoices()[choice()] : undefined;
              if (candidate) void selectChoice(candidate);
              else if (!pickerOpen() || !searching()) void send();
            }}
            onEscape={() => {
              defaultPickerOpen.set(false);
              dismissPicker();
            }}
            onPaste={paste ? (event) => paste.paste(pasteOwner!, event) : undefined}
            onFileDrop={paste ? (event) => paste.drop(pasteOwner!, event) : undefined}
            onFocus={() => {
              if (choosing()) dismissPicker();
              if (defaultPickerOpen()) defaultPickerOpen.set(false);
              editorFocused.set(true);
              paste?.focus(pasteOwner!);
            }}
            onBlur={() => {
              editorFocused.set(false);
              paste?.blur(pasteOwner!);
            }}
          />

          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <If when={attachments}>
              <Button
                surface="sheet"
                emphasis="quiet"
                pressScale="icon"
                accessibilityLabel={tr('Attach files…')}
                onPress={() =>
                  attachments!.open({ owner: props.sessionId, value: !attachments!.picker() })
                }
                disabled={!ready() || busy() || pending() !== null}
                style={{
                  ...iconSlot(),
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                }}
                focusVisibleStyle={resolveControlFocusStyle(theme())}
              >
                <Icon name="plus" size={15} color={theme().surfaces.sheet.foregrounds.muted} />
              </Button>
            </If>
            <Button
              surface="sheet"
              emphasis="quiet"
              pressScale="icon"
              accessibilityLabel={tr('Mention a session')}
              onPress={openPicker}
              disabled={!ready() || busy() || pending() !== null}
              style={{
                ...iconSlot(),
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                backgroundColor: choosing()
                  ? theme().surfaces.sheet.states.selected
                  : 'transparent',
              }}
              focusVisibleStyle={resolveControlFocusStyle(theme())}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.body,
                  fontWeight: FONT_WEIGHTS.medium,
                  color: choosing()
                    ? theme().surfaces.sheet.foregrounds.accentText
                    : theme().surfaces.sheet.foregrounds.muted,
                }}
              >
                @
              </Text>
            </Button>
            <If
              when={
                !guest &&
                Boolean(props.onSetDefaultResponder) &&
                defaultResponderCandidates().length > 0
              }
            >
              <View ref={(node) => defaultResponderAnchor.set(node)}>
                <Button
                  surface="sheet"
                  emphasis="quiet"
                  testID="room-default-responder-button"
                  accessibilityLabel={
                    activeDefaultResponder()
                      ? tr('Default: {name}', {
                          name: props.name(activeDefaultResponder()!),
                        })
                      : tr('Default Agent')
                  }
                  disabled={!ready() || settingDefaultResponder()}
                  onPress={toggleDefaultPicker}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 5,
                    height: isTouchIdiom() ? 34 : 26,
                    minHeight: isTouchIdiom() ? 34 : 26,
                    maxWidth: 196,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    backgroundColor: defaultPickerOpen()
                      ? theme().surfaces.sheet.states.selected
                      : activeDefaultResponder()
                        ? theme().colors.surface
                        : 'transparent',
                    opacity: defaultResponderOverridden()
                      ? 0.52
                      : activeDefaultResponder() || defaultPickerOpen()
                        ? 1
                        : 0.72,
                  }}
                  hoverStyle={{ backgroundColor: theme().surfaces.sheet.states.hover, opacity: 1 }}
                  activeStyle={{ backgroundColor: theme().surfaces.sheet.states.press, opacity: 1 }}
                  focusVisibleStyle={resolveControlFocusStyle(theme())}
                >
                  <If
                    when={activeDefaultResponder()}
                    else={<Icon name="bot" size={13} color={theme().colors.muted} />}
                  >
                    {(id) => (
                      <RoomAvatar
                        id={id}
                        name={() => props.name(id())}
                        size={15}
                        fontSize={9}
                        sessionId={props.sessionId}
                        avatarId={() => props.avatarId?.(id())}
                      />
                    )}
                  </If>
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: activeDefaultResponder()
                          ? theme().colors.text
                          : theme().colors.muted,
                        flexShrink: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {activeDefaultResponder()
                      ? tr('Default: {name}', {
                          name: props.name(activeDefaultResponder()!),
                        })
                      : tr('Default')}
                  </Text>
                  <Icon name="down" size={12} color={theme().colors.muted} />
                </Button>
              </View>
            </If>
            <If when={Boolean(guest && guest.mode !== 'chat_only' && activeDefaultResponder())}>
              <View
                testID="room-default-responder-readonly"
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  height: isTouchIdiom() ? 34 : 26,
                  maxWidth: 196,
                  paddingHorizontal: 8,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  backgroundColor: theme().colors.surface,
                  opacity: defaultResponderOverridden() ? 0.52 : 1,
                }}
              >
                <RoomAvatar
                  id={() => activeDefaultResponder()!}
                  name={() => props.name(activeDefaultResponder()!)}
                  size={15}
                  fontSize={9}
                  sessionId={props.sessionId}
                  avatarId={() => props.avatarId?.(activeDefaultResponder()!)}
                />
                <Text
                  style={[
                    { ...captionStyle(), color: theme().colors.secondary, flexShrink: 1 },
                    { numberOfLines: 1 },
                  ]}
                >
                  {tr('Default: {name}', {
                    name: props.name(activeDefaultResponder()!),
                  })}
                </Text>
              </View>
            </If>
            <If when={!guest && hasBusyTarget()}>
              <Button
                surface="sheet"
                emphasis="quiet"
                accessibilityLabel={
                  delivery() === 'queue' ? tr('Queue delivery') : tr('Steer delivery')
                }
                onPress={() => delivery.set(delivery() === 'queue' ? 'steer' : 'queue')}
                disabled={busy() || pending() !== null}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  height: isTouchIdiom() ? 34 : 26,
                  minHeight: isTouchIdiom() ? 34 : 26,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  backgroundColor:
                    delivery() === 'queue' ? theme().surfaces.sheet.states.selected : 'transparent',
                }}
                focusVisibleStyle={resolveControlFocusStyle(theme())}
              >
                <Icon
                  name={delivery() === 'queue' ? 'queue' : 'activity'}
                  size={12}
                  color={delivery() === 'queue' ? theme().colors.accentText : theme().colors.muted}
                />
                <Text
                  style={{
                    ...captionStyle(),
                    color:
                      delivery() === 'queue' ? theme().colors.accentText : theme().colors.muted,
                  }}
                >
                  {delivery() === 'queue' ? tr('Queue delivery') : tr('Steer delivery')}
                </Text>
              </Button>
            </If>
            <View style={{ flex: 1 }} />
            <Button
              emphasis="bare"
              pressScale="icon"
              accessibilityLabel={tr('Send message')}
              onPress={() => void send()}
              disabled={!canSend()}
              class={
                motionEnabled()
                  ? `transition-colors duration-150 ease-[cubic-bezier(${COMPOSER_EASE_OUT.join(',')})]`
                  : undefined
              }
              style={{
                ...iconSlot(),
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                backgroundColor: canSend()
                  ? theme().colors.action
                  : theme().surfaces.sheet.states.hover,
              }}
              hoverStyle={{ backgroundColor: theme().colors.actionHover }}
              activeStyle={{
                backgroundColor: sendPressBg(),
                ...(motionEnabled() ? { transform: [{ scale: 0.92 }] } : {}),
              }}
              focusVisibleStyle={resolveActionFocusStyle(theme())}
            >
              <If when={busy()} else={<Icon name="send" size={14} color={sendIconColor()} />}>
                <LoadingIndicator color={theme().colors.muted} />
              </If>
            </Button>
          </View>
        </View>
      </View>
    </View>
  );
}
