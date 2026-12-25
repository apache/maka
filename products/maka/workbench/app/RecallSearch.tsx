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
  inputAction,
  List,
  platform,
  signal,
  Text,
  untracked,
  View,
  windowSize,
} from 'nsh';
import { Select } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { InputRef, ListRef } from 'nsh';
import { keymap } from 'nsh';
import type {
  AgentRecallPage,
  AgentRecallPassage,
  AgentSession,
  HistoryRowAddress,
  RecallQuery,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { recallDestination, type RecallResult as Result } from './sidebarMultiComputer';
import { useHost } from './host';
import { Icon } from './Icon';
import { LoadingIndicator } from './Loading';
import { tr } from './locale';
import { formatSidebarRelativeTime, isValidRelativeTimestamp } from './sidebarRelativeTime';
import { createText, errorText, renderText, UiError, type UiText } from './text';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { DialogClose, ModalDialog } from './ModalDialog';
import {
  settingsControlActiveStyle,
  settingsControlHoverStyle,
  settingsControlSurfaceStyle,
} from './SettingsPage';
import {
  Button,
  C,
  captionTextStyle,
  compact,
  dropdownMotionProps,
  floatingStyle,
  isDark,
  menuRowStyle,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  SearchClearButton,
  sectionHeaderTextStyle,
  stateLayer,
  lineWidth,
  radius,
  fontSizes,
  fontWeights,
} from './ui';

export type RecallAnchor = {
  messageId: string;
  position: HistoryRowAddress;
  through: number;
  query?: string;
  terms?: readonly string[];
};
export type RecallTarget = Omit<ReturnType<typeof recallDestination>, 'anchor'> & {
  anchor?: RecallAnchor;
};
type Request = {
  rootId: string;
  id: number;
  terms: RecallQuery['terms'];
  /** The one conversation searched, or null for all of them. */
  sessionId: string | null;
  signature: string;
  stream: { next(): Promise<AgentRecallPage | null>; close(): Promise<void> } | null;
  closing: Promise<void> | null;
  reading: boolean;
};
type Answer = { request: Request; results: Result[]; gaps: string[] };
type SearchState =
  | { kind: 'empty' }
  | { kind: 'loading'; request: Request }
  | { kind: 'failed'; request: Request; error: UiText }
  | ({ kind: 'ready' } & Answer);
type Row =
  | {
      id: string;
      kind: 'result';
      request: number;
      index: number;
      result: Result;
      /** Found within one conversation, so its title and folder go unsaid. */
      within: boolean;
    }
  | { id: string; kind: 'gap'; reason: string };
type Selection = { request: number; index: number };
type RecentRow = {
  ref: { rootId: string; sessionId: string; kind: 'agent' };
  session: Pick<AgentSession, 'id' | 'title' | 'workspace' | 'updatedAt' | 'activity'>;
};
const SEARCH_PAUSE_MS = 250;
const LEADING_TITLES = 3;
const RECENT_LIMIT = 12;

function workspaceFolderName(path: string): string {
  const cleaned = path.replace(/[\\/]+$/, '');
  const parts = cleaned.split(/[\\/]/).filter(Boolean);
  return parts.at(-1) ?? cleaned;
}

function excerptRuns(passage: AgentRecallPassage) {
  const runs: { text: string; matched: boolean }[] = [];
  let end = 0;
  for (const range of passage.highlights) {
    if (range.start > end)
      runs.push({ text: passage.excerpt.slice(end, range.start), matched: false });
    runs.push({ text: passage.excerpt.slice(range.start, range.end), matched: true });
    end = range.end;
  }
  if (end < passage.excerpt.length) runs.push({ text: passage.excerpt.slice(end), matched: false });
  return runs;
}

export function RecallSearch(props: {
  fleet?: WorkspaceBrowserFleet;
  initialRootId?: string;
  initialQuery?: string;
  origin: string | null;
  /** Start in the origin conversation only; the dialog can widen the search. */
  within?: boolean;
  open(origin: string | null, target: RecallTarget): Promise<boolean | void>;
  onImport?(): void;
  close(): void;
}) {
  const host = useHost();
  const origin = props.origin;
  const fleet = props.fleet;
  const rootId = signal(props.initialRootId ?? host.rootId);
  const computers = computed(
    () =>
      fleet
        ?.roots()
        .filter(
          (root) =>
            root.rootId === rootId() || (root.connected && root.endpoints.includes('agent')),
        )
        .map((root) => ({
          value: root.rootId,
          title: root.rootId === fleet.localRootId ? tr('This computer') : root.name,
        })) ?? [],
  );
  const initialQuery = props.initialQuery?.trim() ?? '';
  const query = signal(initialQuery);
  const within = signal(props.within === true && origin !== null);
  const state = signal<SearchState>({ kind: 'empty' });
  const lastAnswer = signal<Answer | null>(null);
  const recentState = signal<{
    rootId: string;
    status: 'idle' | 'loading' | 'ready' | 'failed';
    rows: readonly RecentRow[];
    error: UiText;
  }>({ rootId: '', status: 'idle', rows: [], error: '' });
  const selected = signal(0);
  const opening = signal(false);
  const openError = createText();
  let alive = true;
  let sequence = 0;
  let recentSeq = 0;
  let wanted: Request | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let recentList: ListRef | undefined;
  let resultsList: ListRef | undefined;
  let input: InputRef | undefined;
  const searchFocused = signal(false);
  const loadRecent = (targetRoot: string) => {
    if (!alive) return;
    if (targetRoot !== host.rootId && !fleet?.recall) return;
    const reqId = ++recentSeq;
    recentState.set({ rootId: targetRoot, status: 'loading', rows: [], error: '' });
    void (async () => {
      try {
        const source =
          targetRoot === host.rootId ? host : await fleet!.recall!.resolveHost(targetRoot);
        if (!alive || reqId !== recentSeq) return;
        const page = await source.query('agent', 'list', {
          kind: 'agent',
          filter: 'all',
          rootsOnly: true,
          position: { kind: 'start' },
        });
        if (!alive || reqId !== recentSeq) return;
        recentState.set({
          rootId: targetRoot,
          status: 'ready',
          rows: page.sessions
            .filter((session) => !session.archived)
            .slice(0, RECENT_LIMIT)
            .map((session) => ({
              ref: { rootId: targetRoot, sessionId: session.id, kind: 'agent' as const },
              session,
            })),
          error: '',
        });
      } catch (reason) {
        if (!alive || reqId !== recentSeq) return;
        recentState.set({
          rootId: targetRoot,
          status: 'failed',
          rows: [],
          error: errorText(reason, 'Could not load conversations.'),
        });
      }
    })();
  };
  effect(() => {
    const targetRoot = rootId();
    if (state().kind !== 'empty' || within()) return;
    const current = untracked(recentState);
    if (current.rootId === targetRoot && current.status !== 'idle') return;
    loadRecent(targetRoot);
  });
  const release = (request: Request) => {
    if (!request.stream) return Promise.resolve();
    return (request.closing ??= request.stream.close().catch((reason) => {
      if (alive) openError.set(errorText(reason, 'Could not search conversations.'));
    }));
  };
  const cancel = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    const previous = wanted;
    wanted = null;
    if (previous) void release(previous);
  };
  cleanup(() => {
    alive = false;
    cancel();
  });
  effect(() => {
    if (!searchFocused()) return;
    cleanup(keymap.bind('up', () => move(-1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { when: 'always', repeat: true }));
    // One Escape closes the search, as its close button says; a
    // text field alone would only lose the focus.
    cleanup(keymap.bind('escape', close, { when: 'always' }));
  });
  const answer = computed<Answer | null>(() => {
    const current = state();
    return current.kind === 'ready' ? current : null;
  });
  const displayAnswer = computed<Answer | null>(() => {
    const current = state();
    if (current.kind === 'ready') return current;
    if (current.kind === 'loading') return lastAnswer();
    return null;
  });
  const results = () => answer()?.results ?? [];
  const recentRows = computed<readonly RecentRow[]>(() => {
    const current = recentState();
    return current.rootId === rootId() && current.status === 'ready' ? current.rows : [];
  });
  const recentFailed = () => {
    const current = recentState();
    return (
      state().kind === 'empty' &&
      !within() &&
      current.rootId === rootId() &&
      current.status === 'failed'
    );
  };
  const showingRecent = () => state().kind === 'empty' && !within() && recentRows().length > 0;
  const rows = computed<Row[]>(() => {
    const current = displayAnswer();
    if (!current) return [];
    return [
      ...current.results.map(
        (result, index): Row => ({
          id: `${current.request.id}:result:${index}`,
          kind: 'result',
          request: current.request.id,
          index,
          result,
          within: current.request.sessionId !== null,
        }),
      ),
      ...current.gaps.map(
        (reason, index): Row => ({
          id: `${current.request.id}:gap:${index}`,
          kind: 'gap',
          reason,
        }),
      ),
    ];
  });
  const itemCount = () => (showingRecent() ? recentRows().length : results().length);
  const index = () => Math.min(selected(), Math.max(0, itemCount() - 1));
  const partial = () => Boolean(answer()?.gaps.length);
  const read = async (request: Request) => {
    if (request.reading || request.closing) return;
    request.reading = true;
    try {
      const input = { terms: request.terms, session_id: request.sessionId };
      if (!request.stream) {
        const source =
          request.rootId === host.rootId ? host : await fleet!.recall!.resolveHost(request.rootId);
        if (!alive || wanted !== request) return;
        request.stream = await source.subscribe('agent', 'recall', input);
      }
      if (!alive || wanted !== request) return;
      const page = await request.stream.next();
      if (!alive || wanted !== request) return;
      if (page === null) throw new UiError('Conversation search ended without a result.');
      const previous = answer();
      const titles =
        request.sessionId === null
          ? page.titles.map((session): Result => ({ kind: 'title', session }))
          : [];
      const items = [
        ...(previous?.results ?? []),
        ...titles.slice(0, LEADING_TITLES),
        ...page.passages.map((passage): Result => ({ kind: 'passage', passage })),
        ...titles.slice(LEADING_TITLES),
      ];
      if (page.complete || page.gaps.length) void release(request);
      request.reading = false;
      const nextAnswer: Answer = { request, results: items, gaps: page.gaps };
      batch(() => {
        lastAnswer.set(nextAnswer);
        state.set({ kind: 'ready', ...nextAnswer });
      });
      if (!previous && (items.length || page.gaps.length))
        resultsList?.scrollToIndex({ index: 0, animated: false });
    } catch (reason) {
      if (alive && wanted === request)
        batch(() => {
          lastAnswer.set(null);
          state.set({
            kind: 'failed',
            request,
            error: errorText(reason, 'Could not search conversations.'),
          });
        });
      await release(request);
    } finally {
      if (!alive || wanted !== request) await release(request);
    }
  };
  const loadMore = () => {
    const current = answer();
    if (current && wanted === current.request) void read(current.request);
  };
  const search = (text: string, immediate = false) => {
    if (!alive || opening()) return;
    const [first, ...rest] = text.trim().split(/\s+/);
    const terms: RecallQuery['terms'] | null = first ? [first, ...rest] : null;
    const sessionId = within() ? origin : null;
    const signature = JSON.stringify([rootId(), terms, sessionId]);
    query.set(text);
    if (!immediate && signature === wanted?.signature) return;
    cancel();
    wanted = terms
      ? {
          id: ++sequence,
          rootId: rootId(),
          terms,
          sessionId,
          signature,
          stream: null,
          closing: null,
          reading: false,
        }
      : null;
    batch(() => {
      if (!wanted) lastAnswer.set(null);
      state.set(wanted ? { kind: 'loading', request: wanted } : { kind: 'empty' });
      selected.set(0);
      openError.set('');
    });
    if (wanted) {
      const request = wanted;
      timer = setTimeout(
        () => {
          timer = undefined;
          if (alive && wanted === request) void read(request);
        },
        immediate ? 0 : SEARCH_PAUSE_MS,
      );
    }
  };
  if (initialQuery) search(initialQuery, true);
  const failure = () => {
    const current = state();
    return current.kind === 'failed' ? current : null;
  };
  const retry = (request: number | undefined) => {
    const current = state();
    if (alive && current.kind === 'failed' && current.request.id === request) search(query(), true);
  };
  const move = (delta: number) => {
    const count = itemCount();
    if (!alive || opening() || count === 0) return;
    if (!showingRecent() && state().kind !== 'ready') return;
    const next = Math.max(0, Math.min(count - 1, index() + delta));
    selected.set(next);
    (showingRecent() ? recentList : resultsList)?.scrollToIndex({
      index: next,
      animated: false,
      viewPosition: delta > 0 ? 1 : 0,
    });
  };
  const open = signal(true);
  const openTarget = async (target: RecallTarget, rowIndex: number) => {
    if (!untracked(open) || !alive || opening()) return;
    batch(() => {
      selected.set(rowIndex);
      opening.set(true);
      openError.set('');
    });
    try {
      const opened = await props.open(origin, target);
      if (alive && opened !== false) close();
    } catch (reason) {
      if (alive) openError.set(errorText(reason, 'Could not open the conversation.'));
    } finally {
      if (alive) opening.set(false);
    }
  };
  const choose = async (selection: Selection) => {
    const current = state();
    if (current.kind !== 'ready' || current.request.id !== selection.request) return;
    const result = results()[selection.index];
    if (!result) return;
    const baseTarget = recallDestination(current.request.rootId, result);
    const trimmedQuery = query().trim();
    const target: RecallTarget =
      baseTarget.anchor && (trimmedQuery || current.request.terms.length > 0)
        ? {
            ...baseTarget,
            anchor: {
              ...baseTarget.anchor,
              query: trimmedQuery || current.request.terms.join(' '),
              terms: [...current.request.terms],
            },
          }
        : baseTarget;
    await openTarget(target, selection.index);
  };
  const chooseRecent = async (ref: RecentRow['ref']) => {
    const rowIndex = recentRows().findIndex(
      (row) => row.ref.rootId === ref.rootId && row.ref.sessionId === ref.sessionId,
    );
    await openTarget({ ref }, rowIndex >= 0 ? rowIndex : 0);
  };
  const submit = () => {
    if (!untracked(open)) return;
    if (showingRecent()) {
      const row = recentRows()[index()];
      if (row) void chooseRecent(row.ref);
      return;
    }
    const current = state();
    if (current.kind === 'loading' && timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
      if (wanted === current.request) void read(current.request);
      return;
    }
    if (current.kind === 'ready') void choose({ request: current.request.id, index: index() });
  };
  const close = () => {
    if (!alive) return;
    if (platform.idiom === 'terminal') {
      props.close();
      return;
    }
    if (untracked(open)) open.set(false);
  };
  const widen = (value: boolean) => {
    if (!alive || opening()) return;
    if (within() === value) {
      input?.focus();
      return;
    }
    batch(() => {
      within.set(value);
      lastAnswer.set(null);
    });
    search(query());
    input?.focus();
  };
  const terminal = platform.idiom === 'terminal';
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  const now = Date.now();
  const canScope = () => origin !== null && rootId() === host.rootId;
  const showComputerSelect = () =>
    Boolean(fleet?.recall) && (computers().length > 1 || rootId() !== host.rootId);
  const narrowBar = () =>
    !terminal && (compact() || windowSize().width < 560) && (canScope() || showComputerSelect());
  const showImport = () =>
    Boolean(props.onImport) &&
    rootId() === host.rootId &&
    !within() &&
    (state().kind === 'empty' || rows().length === 0);
  const showFooter = () => showImport() || !within() || (!terminal && !touch);
  const RECENT_ROW_HEIGHT = 36;
  const rowHeight = (row: Row) =>
    row.kind === 'gap' ? 36 : row.result.kind === 'title' ? 40 : row.within ? 56 : 74;
  const listHeight = () => {
    const current = rows();
    if (current.length === 0) return 88;
    let total = 0;
    for (const row of current) total += rowHeight(row);
    return Math.min(total, 420);
  };
  const recentListHeight = () => Math.min(recentRows().length * RECENT_ROW_HEIGHT, 396);
  const keycapStyle = () => ({
    paddingHorizontal: 5,
    paddingVertical: 1,
    borderRadius: radius(4),
    backgroundColor: C.background,
    borderWidth: lineWidth(),
    borderColor: C.lineSoft,
  });
  const scopeSelect = () => (
    <Select
      accessibilityLabel={tr('Search conversation history')}
      value={within() ? 'within' : 'all'}
      items={[
        { value: 'all', title: tr('All conversations') },
        { value: 'within', title: tr('This conversation') },
      ]}
      offset={6}
      {...dropdownMotionProps('bottom', 'start')}
      popupStyle={{ ...floatingStyle(), minWidth: 184, padding: 4 }}
      trigger={
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: touch ? 32 : 28,
            paddingHorizontal: 10,
            borderRadius: radius(PILL),
            ...settingsControlSurfaceStyle(),
          }}
          hoverStyle={settingsControlHoverStyle()}
          activeStyle={settingsControlActiveStyle()}
          focusVisibleStyle={quietFocusStyle()}
        >
          <Text
            style={{
              fontSize: fontSizes.secondary,
              lineHeight: 18,
              fontWeight: fontWeights.medium,
              color: C.text,
            }}
          >
            {within() ? tr('This conversation') : tr('All conversations')}
          </Text>
          <Icon name="down" size={12} color={C.muted} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${stateLayer('hover')}]`}
      renderItem={(item) => (
        <View style={menuRowStyle()}>
          <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>{item.title}</Text>
          <If when={(within() ? 'within' : 'all') === item.value}>
            <Icon name="check" color={C.accentText} size={14} />
          </If>
        </View>
      )}
      disabled={opening()}
      onOpenChange={({ open: isOpen, reason }) => {
        if (!isOpen && reason === 'select') input?.focus();
      }}
      onChange={({ value }) => {
        if (value === 'within') widen(true);
        else if (value === 'all') widen(false);
        else input?.focus();
      }}
    />
  );
  const computerSelect = () => (
    <Select
      accessibilityLabel={tr('Computers')}
      value={rootId()}
      items={computers()}
      style={{ flexShrink: 0 }}
      offset={6}
      {...dropdownMotionProps('bottom', narrowBar() ? 'start' : 'end')}
      popupStyle={{ ...floatingStyle(), minWidth: 200, maxHeight: 280, padding: 4 }}
      trigger={
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: touch ? 32 : 28,
            paddingHorizontal: 8,
            borderRadius: radius(PILL),
            ...settingsControlSurfaceStyle(),
          }}
          hoverStyle={settingsControlHoverStyle()}
          activeStyle={settingsControlActiveStyle()}
          focusVisibleStyle={quietFocusStyle()}
        >
          <Icon
            name={rootId() === fleet?.localRootId ? 'app' : 'globe'}
            color={C.muted}
            size={13}
          />
          <Text
            style={{
              ...captionTextStyle,
              color: C.text,
              maxWidth: 110,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {computers().find((item) => item.value === rootId())?.title ?? tr('Offline')}
          </Text>
          <Icon name="down" color={C.muted} size={12} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${stateLayer('hover')}]`}
      renderItem={(item) => (
        <View style={menuRowStyle()}>
          <Text style={{ ...captionTextStyle, color: C.text, flex: 1 }}>{item.title}</Text>
          <If when={item.value === rootId()}>
            <Icon name="check" color={C.accentText} size={14} />
          </If>
        </View>
      )}
      disabled={opening()}
      onOpenChange={({ open: isOpen, reason }) => {
        if (!isOpen && reason === 'select') input?.focus();
      }}
      onChange={({ value }) => {
        if (value === null || opening()) return;
        if (value === rootId()) {
          input?.focus();
          return;
        }
        batch(() => {
          rootId.set(value);
          within.set(false);
          lastAnswer.set(null);
          search(query(), true);
        });
        input?.focus();
      }}
    />
  );
  return (
    <ModalDialog
      open={open()}
      size="form"
      launcher
      onCancel={close}
      onClose={() => {
        if (alive) props.close();
      }}
      style={{
        maxWidth: 620,
        flexShrink: 1,
        padding: 0,
        gap: 0,
        ...(terminal ? {} : { borderRadius: radius(16), overflow: 'hidden' }),
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          paddingHorizontal: terminal ? 8 : 12,
          height: terminal ? 24 : compact() ? 44 : 48,
        }}
      >
        <If
          when={canScope() && !narrowBar()}
          else={<Icon name="search" size={15} color={searchFocused() ? C.text : C.muted} />}
        >
          {scopeSelect()}
        </If>
        <Input
          ref={(node) => {
            input = node;
          }}
          onFocus={() => searchFocused.set(true)}
          onBlur={() => searchFocused.set(false)}
          testID="recall-search"
          accessibilityLabel={tr('Search conversation history')}
          autoFocus={!touch}
          value={query()}
          onChange={({ value: text }) => search(text)}
          onSubmit={submit}
          submitBehavior="submit"
          readonly={opening()}
          placeholder={within() ? tr('Search messages…') : tr('Search titles and messages…')}
          style={{
            flex: 1,
            minWidth: 0,
            height: '100%',
            color: C.text,
            placeholderColor: C.muted,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            fontSize: touch ? 16 : fontSizes.body,
          }}
        />
        <If when={state().kind === 'loading'}>
          <LoadingIndicator size={14} color={C.muted} />
        </If>
        <SearchClearButton
          compact
          visible={query().length > 0 && !opening()}
          onPress={() => {
            search('');
            input?.focus();
          }}
        />
        <If when={showComputerSelect() && !narrowBar()}>{computerSelect()}</If>
        <DialogClose disabled={opening()} onPress={close} />
      </View>
      <If when={narrowBar()}>
        <View
          style={{
            flexDirection: 'row',
            flexWrap: 'wrap',
            alignItems: 'center',
            gap: 6,
            paddingHorizontal: 12,
            paddingBottom: 8,
          }}
        >
          <If when={canScope()}>{scopeSelect()}</If>
          <If when={showComputerSelect()}>{computerSelect()}</If>
        </View>
      </If>

      <View style={{ height: lineWidth(), backgroundColor: C.lineSoft }} />

      {/* Instant recent conversations when query is empty (Spotlight / ChatGPT style) */}
      <If when={showingRecent()}>
        <View style={{ padding: terminal ? 0 : 6, flexShrink: 1, minHeight: 0 }}>
          <If when={!terminal}>
            <Text
              style={{
                ...sectionHeaderTextStyle(),
                paddingHorizontal: 10,
                paddingTop: 4,
                paddingBottom: 4,
              }}
            >
              {tr('Conversations')}
            </Text>
          </If>
          <List
            each={recentRows()}
            keyExtractor={(row) => `${row.ref.rootId}:${row.session.id}`}
            estimatedItemSize={RECENT_ROW_HEIGHT}
            ref={(node) => {
              recentList = node;
            }}
            style={{ height: recentListHeight(), flexShrink: 1, minHeight: 0 }}
          >
            {(item, rowIndex) => {
              const session = () => item().session;
              const title = () => session().title || tr('Untitled conversation');
              const folder = () => workspaceFolderName(session().workspace.path);
              const age = () =>
                isValidRelativeTimestamp(session().updatedAt)
                  ? formatSidebarRelativeTime(session().updatedAt, now, tr('now'))
                  : '';
              const active = () =>
                session().activity === 'working' || session().activity === 'waiting';
              const isSelected = () => index() === rowIndex();
              return (
                <Button
                  accessibilityLabel={tr('Open conversation {title}', { title: title() })}
                  onPress={() => void chooseRecent(item().ref)}
                  disabled={opening()}
                  selected={isSelected()}
                  style={{
                    height: RECENT_ROW_HEIGHT,
                    minWidth: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    paddingHorizontal: 10,
                    gap: 10,
                    borderRadius: terminal ? 0 : radius(10),
                    backgroundColor: isSelected() ? stateLayer('selected') : 'transparent',
                  }}
                  hoverStyle={{ backgroundColor: stateLayer('hover') }}
                  activeStyle={quietActiveStyle()}
                >
                  <View
                    style={[
                      { width: 14, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
                      { pointerEvents: 'none' },
                    ]}
                  >
                    <If
                      when={active()}
                      else={
                        <Icon
                          name="conversation"
                          size={14}
                          color={isSelected() ? C.text : C.muted}
                        />
                      }
                    >
                      <View
                        style={{
                          width: 7,
                          height: 7,
                          borderRadius: 4,
                          backgroundColor: C.accent,
                        }}
                      />
                    </If>
                  </View>
                  <Text
                    style={[
                      {
                        fontSize: fontSizes.secondary,
                        lineHeight: 18,
                        flex: 1,
                        minWidth: 0,
                        color: C.text,
                        fontWeight: isSelected() ? fontWeights.medium : fontWeights.regular,
                      },
                      { pointerEvents: 'none', numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {title()}
                  </Text>
                  <If when={Boolean(folder())}>
                    <Text
                      style={[
                        {
                          fontSize: fontSizes.small,
                          lineHeight: 16,
                          color: C.muted,
                          maxWidth: 120,
                          flexShrink: 0,
                        },
                        { pointerEvents: 'none', numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {folder()}
                    </Text>
                  </If>
                  <If when={Boolean(age())}>
                    <Text
                      style={[
                        {
                          fontSize: fontSizes.small,
                          lineHeight: 16,
                          color: C.muted,
                          minWidth: 28,
                          textAlign: 'right',
                          flexShrink: 0,
                        },
                        { pointerEvents: 'none' },
                      ]}
                    >
                      {age()}
                    </Text>
                  </If>
                </Button>
              );
            }}
          </List>
        </View>
      </If>

      <If when={recentFailed()}>
        <View style={{ paddingHorizontal: 12, paddingTop: 10 }}>
          <InlineCallout
            tone="danger"
            message={renderText(recentState().error)}
            action={{ label: tr('Retry'), onPress: () => loadRecent(rootId()) }}
          />
        </View>
      </If>

      <If when={state().kind === 'empty' && !showingRecent() && !recentFailed()}>
        <View
          style={{
            paddingVertical: terminal ? 12 : 28,
            paddingHorizontal: 24,
            alignItems: 'center',
            justifyContent: 'center',
            gap: 8,
          }}
        >
          <If when={!terminal}>
            <View
              style={{
                width: 34,
                height: 34,
                borderRadius: radius(10),
                backgroundColor: C.card,
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="search" size={15} color={C.muted} />
            </View>
          </If>
          <Text style={{ ...captionTextStyle, color: C.secondary }}>
            {tr('Type words to search conversation history.')}
          </Text>
        </View>
      </If>
      <If when={state().kind === 'loading' && rows().length === 0}>
        <View
          style={{
            height: terminal ? 36 : 88,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <LoadingIndicator size={16} color={C.muted} />
        </View>
      </If>
      <If
        when={state().kind === 'failed'}
        else={
          <If when={state().kind === 'ready' || rows().length > 0}>
            <View style={{ padding: terminal ? 0 : 6, flexShrink: 1, minHeight: 0 }}>
              <List
                each={rows()}
                onLoadMore={loadMore}
                estimatedItemSize={56}
                ref={(node) => {
                  resultsList = node;
                }}
                style={{
                  height: listHeight(),
                  flexShrink: 1,
                  minHeight: 0,
                  opacity: state().kind === 'ready' ? 1 : 0.5,
                }}
                empty={
                  <If when={state().kind === 'ready'}>
                    <View
                      style={{
                        paddingVertical: 24,
                        paddingHorizontal: 16,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {within()
                          ? tr('No matching messages.')
                          : tr('No matching conversations or messages.')}
                      </Text>
                    </View>
                  </If>
                }
              >
                {(item) => (
                  <Each of={[item()]} key={(row: Row) => row.id}>
                    {(value) => {
                      const row = value();
                      if (row.kind === 'gap')
                        return (
                          <View style={{ paddingHorizontal: 10, paddingVertical: 8 }}>
                            <Text style={{ ...captionTextStyle, color: C.warning }}>
                              {row.reason}
                            </Text>
                          </View>
                        );
                      const result = row.result;
                      const session =
                        result.kind === 'title' ? result.session : result.passage.session;
                      const preview = result.kind === 'passage' ? excerptRuns(result.passage) : [];
                      const title = () => session.title || tr('Untitled conversation');
                      const folder = () => workspaceFolderName(session.workspace.path);
                      const isSelected = () => index() === row.index;
                      return (
                        <Button
                          accessibilityLabel={
                            result.kind === 'title'
                              ? tr('Open conversation {title}', { title: title() })
                              : tr('Open matching passage in {title}', { title: title() })
                          }
                          onPress={inputAction(choose, {
                            request: row.request,
                            index: row.index,
                          })}
                          disabled={opening() || state().kind !== 'ready'}
                          selected={isSelected()}
                          style={{
                            height: rowHeight(row),
                            minWidth: 0,
                            flexDirection: 'column',
                            alignItems: 'stretch',
                            justifyContent: 'center',
                            paddingHorizontal: 10,
                            paddingVertical: 6,
                            gap: 2,
                            borderRadius: terminal ? 0 : radius(10),
                            backgroundColor: isSelected() ? stateLayer('selected') : 'transparent',
                          }}
                          hoverStyle={{ backgroundColor: stateLayer('hover') }}
                          activeStyle={quietActiveStyle()}
                        >
                          <If when={!row.within}>
                            <View
                              style={[
                                { flexDirection: 'row', gap: 8, alignItems: 'center' },
                                { pointerEvents: 'none' },
                              ]}
                            >
                              <Icon
                                name="conversation"
                                size={14}
                                color={isSelected() ? C.text : C.muted}
                              />
                              <Text
                                style={[
                                  {
                                    fontSize: fontSizes.secondary,
                                    lineHeight: 18,
                                    flex: 1,
                                    minWidth: 0,
                                    color: C.text,
                                    fontWeight: fontWeights.medium,
                                  },
                                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                                ]}
                              >
                                {title()}
                              </Text>
                              <If when={session.archived}>
                                <View
                                  style={{
                                    paddingHorizontal: 6,
                                    paddingVertical: 1,
                                    borderRadius: radius(PILL),
                                    backgroundColor: C.card,
                                    borderWidth: lineWidth(),
                                    borderColor: C.lineSoft,
                                  }}
                                >
                                  <Text
                                    style={{
                                      fontSize: fontSizes.caption,
                                      lineHeight: 14,
                                      color: C.muted,
                                    }}
                                  >
                                    {tr('Archived')}
                                  </Text>
                                </View>
                              </If>
                              <If when={Boolean(folder())}>
                                <Text
                                  style={[
                                    {
                                      fontSize: fontSizes.small,
                                      lineHeight: 16,
                                      color: C.muted,
                                      maxWidth: 120,
                                      flexShrink: 0,
                                    },
                                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                                  ]}
                                >
                                  {folder()}
                                </Text>
                              </If>
                            </View>
                          </If>
                          <If when={result.kind === 'passage'}>
                            <Text
                              style={[
                                {
                                  fontSize: fontSizes.small,
                                  lineHeight: 17,
                                  color: C.secondary,
                                  paddingLeft: row.within ? 0 : 22,
                                },
                                {
                                  pointerEvents: 'none',
                                  numberOfLines: 2,
                                  textOverflow: 'ellipsis',
                                },
                              ]}
                            >
                              <Each of={preview}>
                                {(run) => (
                                  <Text
                                    style={
                                      run().matched
                                        ? {
                                            backgroundColor: `${C.accent}33`,
                                            color: C.text,
                                            fontWeight: fontWeights.medium,
                                          }
                                        : {}
                                    }
                                  >
                                    {run().text}
                                  </Text>
                                )}
                              </Each>
                            </Text>
                          </If>
                        </Button>
                      );
                    }}
                  </Each>
                )}
              </List>
            </View>
          </If>
        }
      >
        <View style={{ padding: 16 }}>
          <RegionEmptyError
            tone="danger"
            icon="search"
            title={failure() ? renderText(failure()!.error) : ''}
            retry={inputAction(retry, failure()?.request.id)}
          />
        </View>
      </If>
      <If when={Boolean(openError()) || partial() || opening()}>
        <View style={{ paddingHorizontal: 12, paddingBottom: 10 }}>
          <InlineCallout
            tone={openError() ? 'danger' : partial() ? 'warning' : 'info'}
            message={
              openError() ||
              (partial()
                ? tr('Search is incomplete. Available matches are shown.')
                : tr('Opening conversation…'))
            }
            onDismiss={openError() ? () => openError.set('') : undefined}
          />
        </View>
      </If>
      <If when={showFooter()}>
        <View
          style={{
            borderTopWidth: lineWidth(),
            borderTopColor: C.lineSoft,
            backgroundColor: terminal ? 'transparent' : isDark() ? C.panel : C.surface,
            paddingHorizontal: terminal ? 8 : 12,
            paddingVertical: terminal ? 4 : 8,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <View style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center' }}>
            <If
              when={showImport()}
              else={
                <If when={!within()}>
                  <Text
                    style={[
                      { fontSize: fontSizes.small, lineHeight: 16, color: C.muted },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {tr('Including archived conversations.')}
                  </Text>
                </If>
              }
            >
              <Button
                testID="recall-import-conversation"
                surface="subtle"
                accessibilityLabel={tr('Import from Claude Code, Codex, OpenCode, or Antigravity…')}
                disabled={opening()}
                onPress={() => props.onImport?.()}
                style={{
                  height: 26,
                  paddingHorizontal: 8,
                  borderRadius: radius(8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  flexShrink: 1,
                  minWidth: 0,
                }}
              >
                <Icon name="download" size={13} color={C.muted} />
                <Text
                  style={[
                    { fontSize: fontSizes.small, lineHeight: 16, color: C.secondary },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {tr('Import from Claude Code, Codex, OpenCode, or Antigravity…')}
                </Text>
              </Button>
            </If>
          </View>
          <If when={!terminal && !touch}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                flexShrink: 0,
              }}
            >
              <View style={keycapStyle()}>
                <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>
                  ↑↓
                </Text>
              </View>
              <View style={keycapStyle()}>
                <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>↵</Text>
              </View>
              <View style={keycapStyle()}>
                <Text style={{ fontSize: fontSizes.micro, lineHeight: 14, color: C.muted }}>
                  Esc
                </Text>
              </View>
            </View>
          </If>
        </View>
      </If>
    </ModalDialog>
  );
}
