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
  RecallQuery,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { WorkspaceBrowserFleet } from './ComputerFilterPopover';
import type { RecallResult } from './sidebarMultiComputer';
import {
  mergeMatches,
  recallMatches,
  catalogQuery,
  searchDestination,
  searchSubject,
  taskMatches,
  type Scope,
  type SearchResult,
  type SearchScope,
} from './recallSearchCore';
import { useHost } from './host';
import { Icon } from './Icon';
import { RoomHomeLabel } from './RoomAgentLabels';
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
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  SearchClearButton,
  useDelayedLoading,
  SegmentedControl,
  dropdownMotionConfig,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';

import type { RecallAnchor } from '../../../../packages/plugin-sdk/src/workbench-views.js';

export type { RecallAnchor, SearchScope };
export type RecallTarget = Omit<ReturnType<typeof searchDestination>, 'anchor'> & {
  anchor?: RecallAnchor;
};
type Request = {
  rootId: string;
  id: number;
  terms: RecallQuery['terms'] | null;
  scope: Scope;
  stream: {
    next(): Promise<AgentRecallPage | null>;
    close(): Promise<void>;
  } | null;
  closing: Promise<void> | null;
  reading: boolean;
};
type Answer = { request: Request; results: RecallResult[]; gaps: string[]; after?: string | null };
type SearchState =
  | { kind: 'empty' }
  | { kind: 'loading'; request: Request; previous: Answer | null }
  | { kind: 'failed'; request: Request; error: UiText }
  | ({ kind: 'ready' } & Answer);
type Row =
  | {
      id: string;
      kind: 'result';
      index: number;
      result: SearchResult;
      within: boolean;
      recent: boolean;
    }
  | { id: string; kind: 'gap'; reason: string };
type Selection = { id: string; index: number };
const SEARCH_PAUSE_MS = 250;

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
      runs.push({
        text: passage.excerpt.slice(end, range.start),
        matched: false,
      });
    runs.push({
      text: passage.excerpt.slice(range.start, range.end),
      matched: true,
    });
    end = range.end;
  }
  if (end < passage.excerpt.length) runs.push({ text: passage.excerpt.slice(end), matched: false });
  return runs;
}

export function RecallSearch(props: {
  fleet?: WorkspaceBrowserFleet;
  initialRootId?: string;
  initialScope?: SearchScope;
  initialQuery?: string;
  origin: string | null;
  within?: boolean;
  open(origin: string | null, target: RecallTarget): Promise<boolean | void>;
  onImport?(): void;
  close(): void;
}) {
  const theme = () => useResolvedTheme();
  const compact = () => windowSize().height < 480;
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const groupText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'group', { includeSelected: true });
  const highlightText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', {
      backdrop: resolveOpaqueLayer(
        withAlpha(theme().colors.accent, 0.2),
        theme().surfaces.floating.background,
      ),
    });
  const captionTextStyle = () => resolveSecondaryTextStyle(theme());

  const host = useHost();
  const origin = props.origin;
  const fleet = props.fleet;
  const work = fleet?.bakaWorkbench;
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
  const scope = signal<Scope>(
    props.within && origin !== null && rootId() === host.rootId
      ? 'within'
      : (props.initialScope ?? 'all'),
  );
  const within = () => scope() === 'within';
  const state = signal<SearchState>({ kind: 'empty' });
  const showSearchLoading = useDelayedLoading(() => state().kind === 'loading');
  const showInitialLoading = useDelayedLoading(
    () => state().kind === 'loading' && rows().length === 0,
  );
  const selected = signal(0);
  const opening = signal(false);
  const openError = createText();
  let alive = true;
  let sequence = 0;
  const currentRequest = () => {
    const current = untracked(state);
    return current.kind === 'empty' ? null : current.request;
  };
  let timer: ReturnType<typeof setTimeout> | undefined;
  let resultsList: ListRef | undefined;
  let input: InputRef | undefined;
  const searchFocused = signal(false);
  const release = (request: Request) => {
    if (!request.stream) return Promise.resolve();
    return (request.closing ??= request.stream.close().catch((reason) => {
      if (alive) openError.set(errorText(reason, 'Search failed'));
    }));
  };
  const cancel = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    const previous = currentRequest();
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
    cleanup(keymap.bind('escape', close, { when: 'always' }));
  });
  const answer = computed<Answer | null>(() => {
    const current = state();
    return current.kind === 'ready' ? current : null;
  });
  const displayAnswer = computed<Answer | null>(() => {
    const current = state();
    if (current.kind === 'ready') return current;
    return current.kind === 'loading' ? current.previous : null;
  });
  const displayedRequest = computed(() => displayAnswer()?.request);
  const tasks = computed(() => {
    const request = displayedRequest();
    if (!request || (request.scope !== 'all' && request.scope !== 'tasks')) return [];
    if (!work) return [];
    return taskMatches(
      {
        rootId: work.managerRootId(),
        sessionId: work.sessionId(),
        items: work.items(),
      },
      request.terms,
      request.scope === 'all' && !request.terms,
      work.online,
    );
  });
  const results = computed(() => {
    const current = displayAnswer();
    if (!current) return [];
    if (current.request.scope === 'tasks') return tasks();
    if (current.request.scope !== 'all') return current.results;
    return mergeMatches(
      current.request.rootId,
      tasks(),
      current.results,
      current.request.terms === null,
    );
  });
  const rows = computed<Row[]>(() => {
    const current = displayAnswer();
    if (!current) return [];
    return [
      ...results().map(
        (result, index): Row => ({
          id:
            result.kind === 'task'
              ? JSON.stringify([
                  current.request.id,
                  'task',
                  index,
                  result.item.id,
                  result.ref,
                  result.item.updatedAt,
                ])
              : `${current.request.id}:result:${index}:${searchSubject(result).id}`,
          kind: 'result',
          index,
          result,
          within: current.request.scope === 'within',
          recent: current.request.terms === null,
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
  const itemCount = () => results().length;
  const index = () => Math.min(selected(), Math.max(0, itemCount() - 1));
  const partial = () => Boolean(answer()?.gaps.length);
  const read = async (request: Request) => {
    if (request.reading || request.closing || request.scope === 'tasks') return;
    request.reading = true;
    try {
      let previous = answer();
      if (!request.stream) {
        const source =
          request.rootId === host.rootId ? host : await fleet!.recall!.resolveHost(request.rootId);
        if (!alive || currentRequest() !== request) return;
        if (request.terms === null) {
          if (request.scope === 'within') return;
          const page = await source.query(
            'agent',
            'list',
            catalogQuery(request.scope, previous?.after),
          );
          if (!alive || currentRequest() !== request) return;
          if (page.after && page.after === previous?.after)
            throw new UiError('Conversation paging did not advance. Refresh to continue.');
          const titles = page.sessions.map((session): RecallResult => ({ kind: 'title', session }));
          request.reading = false;
          state.set({
            kind: 'ready',
            request,
            results: previous ? [...previous.results, ...titles] : titles,
            after: request.scope === 'all' ? null : page.after,
            gaps: [],
          });
          return;
        }
        request.stream = await source.subscribe('agent', 'recall', {
          terms: request.terms,
          session_id: request.scope === 'within' ? origin : null,
        });
      }
      while (alive && currentRequest() === request) {
        const page = await request.stream.next();
        if (!alive || currentRequest() !== request) return;
        if (!page) throw new UiError('Conversation search ended without a result.');
        const matches = recallMatches(page, request.scope);
        if (page.complete || page.gaps.length) void release(request);
        else if (!matches.length) continue;
        const count = results().length;
        state.set({
          kind: 'ready',
          request,
          results: previous ? [...previous.results, ...matches] : matches,
          gaps: page.gaps,
        });
        if (previous && !request.closing && count === results().length) {
          previous = answer();
          continue;
        }
        request.reading = false;
        if (!previous && rows().length) resultsList?.scrollToIndex({ index: 0, animated: false });
        return;
      }
    } catch (reason) {
      if (alive && currentRequest() === request)
        state.set({
          kind: 'failed',
          request,
          error: errorText(reason, 'Search failed'),
        });
      await release(request);
    } finally {
      if (!alive || currentRequest() !== request) await release(request);
    }
  };
  const loadMore = () => {
    const current = answer();
    if (current && (current.after || current.request.stream)) void read(current.request);
  };
  const search = (text: string, immediate = false) => {
    if (!alive || opening()) return;
    const [first, ...rest] = text.trim().split(/\s+/);
    const terms: RecallQuery['terms'] | null = first ? [first, ...rest] : null;
    const current = currentRequest();
    query.set(text);
    if (!immediate && current && terms?.join(' ') === current.terms?.join(' ')) return;
    const previous = displayAnswer();
    cancel();
    selected.set(0);
    openError.set('');
    if (!terms && within()) {
      state.set({ kind: 'empty' });
      return;
    }
    const request: Request = {
      id: ++sequence,
      rootId: rootId(),
      terms,
      scope: scope(),
      stream: null,
      closing: null,
      reading: false,
    };
    if (request.scope === 'tasks') {
      state.set({ kind: 'ready', request, results: [], gaps: [] });
      resultsList?.scrollToIndex({ index: 0, animated: false });
      return;
    }
    state.set({
      kind: 'loading',
      request,
      previous:
        terms &&
        previous?.request.terms &&
        previous.request.scope === request.scope &&
        previous.request.rootId === request.rootId
          ? previous
          : null,
    });
    if (!terms || immediate) void read(request);
    else
      timer = setTimeout(() => {
        timer = undefined;
        if (alive && currentRequest() === request) void read(request);
      }, SEARCH_PAUSE_MS);
  };
  untracked(() => search(initialQuery, Boolean(initialQuery)));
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
    if (state().kind !== 'ready' || showInitialLoading()) return;
    const next = Math.max(0, Math.min(count - 1, index() + delta));
    selected.set(next);
    resultsList?.scrollToIndex({
      index: next,
      animated: false,
      viewPosition: delta > 0 ? 1 : 0,
    });
  };
  const open = signal(true);
  const offline = (result: SearchResult) =>
    result.kind === 'task' && !work!.online(result.ref.rootId);
  const choose = async ({ id, index: rowIndex }: Selection) => {
    if (!untracked(open) || !alive || opening()) return;
    const current = answer();
    const row = rows()[rowIndex];
    if (!current || row?.kind !== 'result' || row.id !== id || offline(row.result)) return;
    const baseTarget = searchDestination(current.request.rootId, row.result);
    const trimmedQuery = query().trim();
    const terms = current.request.terms;
    const target: RecallTarget =
      baseTarget.anchor && (trimmedQuery || (terms && terms.length > 0))
        ? {
            ...baseTarget,
            anchor: {
              ...baseTarget.anchor,
              query: trimmedQuery || (terms ? terms.join(' ') : undefined),
              terms: terms ? [...terms] : undefined,
            },
          }
        : baseTarget;
    if (row.within) delete target.homeRoomSessionId;
    batch(() => {
      selected.set(rowIndex);
      opening.set(true);
      openError.set('');
    });
    try {
      const opened = await props.open(origin, target);
      if (alive && opened !== false) close();
    } catch (reason) {
      if (alive) openError.set(errorText(reason, 'Could not open this item.'));
    } finally {
      if (alive) opening.set(false);
    }
  };
  const submit = () => {
    if (!untracked(open)) return;
    const current = state();
    if (current.kind === 'loading' && timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
      void read(current.request);
      return;
    }
    if (showInitialLoading()) return;
    const row = rows()[index()];
    if (row?.kind === 'result') void choose(row);
  };
  const close = () => {
    if (!alive) return;
    // The component remains mounted during the dialog exit transition.
    if (timer !== undefined) cancel();
    if (platform.idiom === 'terminal') {
      props.close();
      return;
    }
    if (untracked(open)) open.set(false);
  };
  const changeScope = (value: Scope) => {
    if (!alive || opening()) return;
    if (scope() !== value)
      batch(() => {
        scope.set(value);
        search(query(), true);
      });
    input?.focus();
  };
  const terminal = platform.idiom === 'terminal';
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  const now = Date.now();
  const canScope = () => origin !== null && rootId() === host.rootId;
  const showComputerSelect = () =>
    Boolean(fleet?.recall) && (computers().length > 1 || rootId() !== host.rootId);
  const narrowBar = () => terminal || compact() || windowSize().width < 560;
  const scopes = computed(() => {
    const options: { value: Scope; title: string }[] = [
      { value: 'all', title: tr('All') },
      ...(fleet?.bakaWorkbench || scope() === 'tasks'
        ? [{ value: 'tasks' as const, title: tr('Tasks') }]
        : []),
      { value: 'conversations', title: tr('Conversations') },
      { value: 'rooms', title: tr('Rooms') },
      { value: 'archived', title: tr('Archived') },
    ];
    if (canScope()) options.push({ value: 'within', title: tr('This conversation') });
    return options;
  });
  const showImport = () =>
    Boolean(props.onImport) &&
    rootId() === host.rootId &&
    (scope() === 'all' || scope() === 'conversations') &&
    (query().trim() === '' || rows().length === 0);
  const showFooter = () =>
    showImport() || (scope() === 'all' && Boolean(query().trim())) || (!terminal && !touch);
  const rowHeight = (row: Row) =>
    row.kind === 'gap' || row.recent
      ? 36
      : row.result.kind !== 'passage'
        ? 40
        : row.within
          ? 56
          : 74;
  const listHeight = () => {
    const current = rows();
    if (current.length === 0) return 88;
    let total = 0;
    for (const row of current) {
      total += rowHeight(row);
      if (total >= 420) return 420;
    }
    return total;
  };
  const keycapStyle = () => ({
    paddingHorizontal: 5,
    paddingVertical: 1,
    borderRadius: resolveThemeNominalRadius(theme(), 4),
    backgroundColor: theme().colors.background,
    borderWidth: theme().geometry.lineWidth,
    borderColor: theme().colors.lineSoft,
  });
  const scopeSelect = () => (
    <Select
      accessibilityLabel={tr('Scope')}
      value={scope()}
      items={scopes()}
      offset={6}
      {...dropdownMotionConfig(theme(), 'bottom', 'start')}
      popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 184, padding: 4 }}
      trigger={
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: touch ? 32 : 28,
            paddingHorizontal: 10,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
            ...settingsControlSurfaceStyle(),
          }}
          hoverStyle={settingsControlHoverStyle()}
          activeStyle={settingsControlActiveStyle()}
          focusVisibleStyle={resolveFocusRingStyle(theme())}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: 18,
              fontWeight: FONT_WEIGHTS.medium,
              color: theme().colors.text,
            }}
          >
            {scopes().find((item) => item.value === scope())!.title}
          </Text>
          <Icon name="down" size={12} color={theme().colors.muted} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${theme().surfaces.floating.states.hover}]`}
      renderItem={(item) => (
        <View style={resolveMenuRowStyle(theme())}>
          <Text style={{ ...captionTextStyle(), color: theme().colors.text, flex: 1 }}>
            {item.title}
          </Text>
          <If when={scope() === item.value}>
            <Icon name="check" color={theme().colors.accentText} size={14} />
          </If>
        </View>
      )}
      disabled={opening()}
      onOpenChange={({ open: isOpen, reason }) => {
        if (!isOpen && reason === 'select') input?.focus();
      }}
      onChange={({ value }) => {
        const option = scopes().find((item) => item.value === value);
        if (option) changeScope(option.value);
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
      {...dropdownMotionConfig(theme(), 'bottom', narrowBar() ? 'start' : 'end')}
      popupStyle={{
        ...resolveFloatingSurfaceStyle(theme()),
        minWidth: 200,
        maxHeight: 280,
        padding: 4,
      }}
      trigger={
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: touch ? 32 : 28,
            paddingHorizontal: 8,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
            ...settingsControlSurfaceStyle(),
          }}
          hoverStyle={settingsControlHoverStyle()}
          activeStyle={settingsControlActiveStyle()}
          focusVisibleStyle={resolveFocusRingStyle(theme())}
        >
          <Icon
            name={rootId() === fleet?.localRootId ? 'app' : 'globe'}
            color={theme().colors.muted}
            size={13}
          />
          <Text
            style={{
              ...captionTextStyle(),
              color: theme().colors.text,
              maxWidth: 110,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {computers().find((item) => item.value === rootId())?.title ?? tr('Offline')}
          </Text>
          <Icon name="down" color={theme().colors.muted} size={12} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${theme().surfaces.floating.states.hover}]`}
      renderItem={(item) => (
        <View style={resolveMenuRowStyle(theme())}>
          <Text style={{ ...captionTextStyle(), color: theme().colors.text, flex: 1 }}>
            {item.title}
          </Text>
          <If when={item.value === rootId()}>
            <Icon name="check" color={theme().colors.accentText} size={14} />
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
          if (within()) scope.set('all');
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
        ...(terminal
          ? {}
          : { borderRadius: resolveThemeNominalRadius(theme(), 16), overflow: 'hidden' }),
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
        <Icon
          name="search"
          size={15}
          color={searchFocused() ? theme().colors.text : theme().colors.muted}
        />
        <Input
          ref={(node) => {
            input = node;
          }}
          onFocus={() => searchFocused.set(true)}
          onBlur={() => searchFocused.set(false)}
          testID="recall-search"
          accessibilityLabel={within() ? tr('Search conversation history') : tr('Search')}
          autoFocus={!touch}
          value={query()}
          onChange={({ value: text }) => search(text)}
          onSubmit={submit}
          submitBehavior="submit"
          readonly={opening()}
          placeholder={
            within()
              ? tr('Search messages…')
              : scope() === 'tasks'
                ? tr('Search…')
                : tr('Search titles and messages…')
          }
          style={{
            flex: 1,
            minWidth: 0,
            height: '100%',
            color: theme().colors.text,
            placeholderColor: theme().colors.muted,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            fontSize: touch ? 16 : FONT_SIZES.body,
          }}
        />
        <View
          style={{
            width: 14,
            height: 14,
            flexShrink: 0,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <If when={showSearchLoading()}>
            <LoadingIndicator size={14} color={theme().colors.muted} />
          </If>
        </View>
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
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          flexWrap: 'wrap',
          paddingHorizontal: terminal ? 8 : 12,
          paddingBottom: terminal ? 2 : 8,
        }}
      >
        <If
          when={narrowBar()}
          else={
            <SegmentedControl
              size="sm"
              accessibilityLabel={tr('Scope')}
              options={scopes().map((option) => ({
                value: option.value,
                label: option.title,
                testID: `recall-scope-${option.value}`,
              }))}
              value={scope()}
              disabled={opening()}
              onChange={(next) => changeScope(next)}
              segmentStyle={{
                height: touch ? 32 : 26,
                minHeight: touch ? 32 : 26,
                paddingHorizontal: 10,
              }}
              textStyle={{
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            />
          }
        >
          {scopeSelect()}
          <If when={showComputerSelect()}>{computerSelect()}</If>
        </If>
      </View>
      <View
        style={{ height: theme().geometry.lineWidth, backgroundColor: theme().colors.lineSoft }}
      />
      <If
        when={showInitialLoading()}
        else={
          <>
            <If when={state().kind === 'empty'}>
              <View
                style={{
                  paddingVertical: terminal ? 12 : 28,
                  paddingHorizontal: 24,
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 8,
                }}
              >
                <Text style={{ ...captionTextStyle(), color: theme().colors.secondary }}>
                  {tr('Type words to search conversation history.')}
                </Text>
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
                            <Text style={{ ...captionTextStyle(), color: theme().colors.muted }}>
                              {within()
                                ? tr('No matching messages.')
                                : query().trim()
                                  ? tr('No matches.')
                                  : tr('Nothing here yet')}
                            </Text>
                          </View>
                        </If>
                      }
                    >
                      {(item) => {
                        const gapRow = () => {
                          const current = item();
                          return current.kind === 'gap' ? current : null;
                        };
                        const resultRow = () => {
                          const current = item();
                          return current.kind === 'gap' ? null : current;
                        };
                        return (
                          <If
                            when={gapRow()}
                            else={
                              <If when={resultRow()}>
                                {(row) => {
                                  const result = () => row().result;
                                  const subject = () => searchSubject(result());
                                  const kind = () => {
                                    const current = subject();
                                    return 'members' in current ? 'task' : current.kind;
                                  };
                                  const preview = computed(() => {
                                    const current = result();
                                    return current.kind === 'passage'
                                      ? excerptRuns(current.passage)
                                      : [];
                                  });
                                  const title = () =>
                                    subject().title ||
                                    (kind() === 'agent'
                                      ? tr('Untitled conversation')
                                      : tr('Untitled'));
                                  const folder = () => {
                                    const current = result();
                                    if (current.kind === 'task') {
                                      const computer = work!.computerName(current.ref.rootId);
                                      return offline(current)
                                        ? tr('{computer} is offline', { computer })
                                        : computer;
                                    }
                                    const session =
                                      current.kind === 'passage'
                                        ? current.passage.session
                                        : current.session;
                                    return workspaceFolderName(session.workspace.path);
                                  };
                                  const age = () =>
                                    isValidRelativeTimestamp(subject().updatedAt)
                                      ? formatSidebarRelativeTime(
                                          subject().updatedAt,
                                          now,
                                          tr('now'),
                                        )
                                      : '';
                                  const active = () => {
                                    const current = subject();
                                    return (
                                      row().recent &&
                                      ('members' in current
                                        ? current.bucket === 'in_progress' ||
                                          current.bucket === 'needs_you'
                                        : current.activity === 'working' ||
                                          current.activity === 'waiting')
                                    );
                                  };
                                  const archived = () => {
                                    const current = subject();
                                    return !('members' in current) && Boolean(current.archived);
                                  };
                                  const homeRoomTitle = () => {
                                    const current = subject();
                                    return 'members' in current ? null : current.homeRoomTitle;
                                  };
                                  const isSelected = () => index() === row().index;
                                  return (
                                    <Button
                                      accessibilityLabel={
                                        result().kind === 'passage'
                                          ? tr('Open matching passage in {title}', {
                                              title: title(),
                                            })
                                          : kind() === 'agent'
                                            ? tr('Open conversation {title}', {
                                                title: title(),
                                              })
                                            : tr('Open {name}', { name: title() })
                                      }
                                      onPress={inputAction(choose, {
                                        id: row().id,
                                        index: row().index,
                                      })}
                                      disabled={
                                        opening() || state().kind !== 'ready' || offline(result())
                                      }
                                      selected={isSelected()}
                                      emphasis="quiet"
                                      surface="floating"
                                      style={{
                                        minHeight: rowHeight(row()),
                                        height: rowHeight(row()),
                                        minWidth: 0,
                                        flexDirection: 'column',
                                        alignItems: 'stretch',
                                        justifyContent: 'center',
                                        paddingHorizontal: 10,
                                        paddingVertical: 6,
                                        gap: 2,
                                        borderRadius: theme().terminal
                                          ? 0
                                          : resolveThemeNominalRadius(theme(), 10),
                                        backgroundColor: isSelected()
                                          ? theme().surfaces.floating.states.selected
                                          : 'transparent',
                                      }}
                                      hoverStyle={{
                                        backgroundColor: theme().surfaces.floating.states.hover,
                                      }}
                                      activeStyle={{
                                        backgroundColor: theme().surfaces.floating.states.press,
                                      }}
                                    >
                                      <If when={!row().within}>
                                        <View
                                          style={[
                                            {
                                              flexDirection: 'row',
                                              gap: 8,
                                              alignItems: 'center',
                                            },
                                            { pointerEvents: 'none' },
                                          ]}
                                        >
                                          <Icon
                                            name={
                                              kind() === 'task'
                                                ? 'inspector'
                                                : kind() === 'room'
                                                  ? 'rooms'
                                                  : 'conversation'
                                            }
                                            size={14}
                                            color={
                                              active()
                                                ? floatingText().accent
                                                : isSelected()
                                                  ? floatingText().text
                                                  : floatingText().muted
                                            }
                                          />
                                          <Text
                                            style={[
                                              {
                                                fontSize: FONT_SIZES.secondary,
                                                lineHeight: 18,
                                                flex: 1,
                                                minWidth: 0,
                                                color: floatingText().text,
                                                fontWeight: FONT_WEIGHTS.medium,
                                              },
                                              {
                                                numberOfLines: 1,
                                                textOverflow: 'ellipsis',
                                              },
                                            ]}
                                          >
                                            {title()}
                                          </Text>
                                          <If when={archived()}>
                                            <View
                                              style={{
                                                paddingHorizontal: 6,
                                                paddingVertical: 1,
                                                borderRadius: resolveThemeNominalRadius(
                                                  theme(),
                                                  PILL,
                                                ),
                                                backgroundColor: theme().surfaces.group.background,
                                                borderWidth: theme().geometry.lineWidth,
                                                borderColor: theme().colors.lineSoft,
                                              }}
                                            >
                                              <Text
                                                style={{
                                                  fontSize: FONT_SIZES.caption,
                                                  lineHeight: 14,
                                                  color: floatingText().muted,
                                                }}
                                              >
                                                {tr('Archived')}
                                              </Text>
                                            </View>
                                          </If>
                                          <RoomHomeLabel title={homeRoomTitle} />
                                          <If when={Boolean(folder()) && !homeRoomTitle()}>
                                            <Text
                                              style={[
                                                {
                                                  fontSize: FONT_SIZES.small,
                                                  lineHeight: 16,
                                                  color: floatingText().muted,
                                                  maxWidth: 120,
                                                  flexShrink: 0,
                                                },
                                                {
                                                  numberOfLines: 1,
                                                  textOverflow: 'ellipsis',
                                                },
                                              ]}
                                            >
                                              {folder()}
                                            </Text>
                                          </If>
                                          <If when={row().recent && Boolean(age())}>
                                            <Text
                                              style={{
                                                fontSize: FONT_SIZES.small,
                                                lineHeight: 16,
                                                color: floatingText().muted,
                                                minWidth: 28,
                                                textAlign: 'right',
                                                flexShrink: 0,
                                              }}
                                            >
                                              {age()}
                                            </Text>
                                          </If>
                                        </View>
                                      </If>
                                      <If when={result().kind === 'passage'}>
                                        <Text
                                          style={[
                                            {
                                              fontSize: FONT_SIZES.small,
                                              lineHeight: 17,
                                              color: floatingText().secondary,
                                              paddingLeft: row().within ? 0 : 22,
                                            },
                                            {
                                              pointerEvents: 'none',
                                              numberOfLines: 2,
                                              textOverflow: 'ellipsis',
                                            },
                                          ]}
                                        >
                                          <Each of={preview()} key="index">
                                            {(run) => (
                                              <Text
                                                style={
                                                  run().matched
                                                    ? {
                                                        backgroundColor: withAlpha(
                                                          theme().colors.accent,
                                                          0.2,
                                                        ),
                                                        color: highlightText().text,
                                                        fontWeight: FONT_WEIGHTS.medium,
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
                              </If>
                            }
                          >
                            {(gap) => (
                              <View
                                style={{
                                  paddingHorizontal: 10,
                                  paddingVertical: 8,
                                }}
                              >
                                <Text
                                  style={{ ...captionTextStyle(), color: theme().colors.warning }}
                                >
                                  {gap().reason}
                                </Text>
                              </View>
                            )}
                          </If>
                        );
                      }}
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
          </>
        }
      >
        <View
          style={{
            height: terminal ? 36 : 88,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <LoadingIndicator size={16} color={theme().colors.muted} />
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
                : tr('Opening…'))
            }
            onDismiss={openError() ? () => openError.set('') : undefined}
          />
        </View>
      </If>
      <If when={showFooter()}>
        <View
          style={{
            borderTopWidth: theme().geometry.lineWidth,
            borderTopColor: theme().colors.lineSoft,
            backgroundColor: terminal
              ? 'transparent'
              : theme().dark
                ? theme().surfaces.panel.background
                : theme().colors.surface,
            paddingHorizontal: terminal ? 8 : 12,
            paddingVertical: terminal ? 4 : 8,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <View
            style={{
              flex: 1,
              minWidth: 0,
              flexDirection: 'row',
              alignItems: 'center',
            }}
          >
            <If
              when={showImport()}
              else={
                <If when={scope() === 'all' && Boolean(query().trim())}>
                  <Text
                    style={[
                      {
                        fontSize: FONT_SIZES.small,
                        lineHeight: 16,
                        color: theme().colors.muted,
                      },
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
                emphasis="subtle"
                surface="floating"
                accessibilityLabel={tr(
                  'Import from Claude Code, Codex, DeepSeek Harness, OpenCode, or Antigravity…',
                )}
                disabled={opening()}
                onPress={() => props.onImport?.()}
                style={{
                  minHeight: 26,
                  height: 26,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  flexShrink: 1,
                  minWidth: 0,
                }}
              >
                <Icon name="download" size={13} color={floatingText().muted} />
                <Text
                  style={[
                    {
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      color: floatingText().secondary,
                    },
                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                  ]}
                >
                  {tr(
                    'Import from Claude Code, Codex, DeepSeek Harness, OpenCode, or Antigravity…',
                  )}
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
                <Text
                  style={{
                    fontSize: FONT_SIZES.micro,
                    lineHeight: 14,
                    color: theme().colors.muted,
                  }}
                >
                  ↑↓
                </Text>
              </View>
              <View style={keycapStyle()}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.micro,
                    lineHeight: 14,
                    color: theme().colors.muted,
                  }}
                >
                  ↵
                </Text>
              </View>
              <View style={keycapStyle()}>
                <Text
                  style={{
                    fontSize: FONT_SIZES.micro,
                    lineHeight: 14,
                    color: theme().colors.muted,
                  }}
                >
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
