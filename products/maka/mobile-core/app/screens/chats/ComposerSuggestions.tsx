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
  createMotion,
  effect,
  fontScale,
  keymap,
  lifecycle,
  reduceMotion,
  Scroll,
  signal,
  Text,
  token,
  type ScrollRef,
  View,
  type InputRef,
} from 'nsh';
import { activeHostInfo } from '../../state/hostPool';
import type { AgentBackendPreference } from '../../bridge';
import { tr } from '../../locale';
import { motion, type } from '../../theme/tokens';
import { Button, Icon } from '../../ui';
import {
  completionToken,
  referenceEdit,
  validSelection,
  type Selection,
} from '../../../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import { promptTemplateEdit } from '../../../../workbench/app/promptTemplatesCore';
import {
  promptHistoryDirections,
  stepPromptHistory,
  touchPromptHistoryCursor,
  type PromptHistoryCursor,
} from '../../../../workbench/app/promptHistory';
import {
  candidateSources,
  otherComputerSessions,
  distinguishSessions,
  fileCandidates,
  slashCandidates,
  type Candidate,
  type Command,
} from './composerCandidates';

import { draftCompletion, sessionMentions } from '../../state/sessionMentions';

type Marker = '@' | '$' | '/';
export function createSuggestions(options: {
  rootId: string;
  sessionId: string;
  enabled: () => boolean;
  composing: () => boolean;
  input: () => InputRef | undefined;
  display: () => ReturnType<typeof sessionMentions>;
  source: () => string;
  insert: (range: Selection, text: string) => void;
  backend: () => AgentBackendPreference | null;
  commands: () => Command[];
  history: () => string[];
  empty: () => boolean;
}) {
  const { rootId, sessionId, input } = options;
  const focused = signal(false);
  const caret = signal<Selection | null>(null);
  const mode = signal<'history' | { source: string; fileStart?: number } | null>(null);
  const cursor = signal<PromptHistoryCursor | null>(null);
  const text = () => options.display().text;
  const selection = computed(() => {
    const range = caret();
    if (range) return range;
    const end = text().length;
    return { start: end, end };
  });
  const generation = computed(() => activeHostInfo(rootId)?.generation);
  const backendKey = computed(() => JSON.stringify(options.backend()));
  const available = () => options.enabled() && generation() !== undefined;
  const ready = computed(() => focused() && lifecycle() === 'active' && available());
  const active = computed(() => ready() && !options.composing());
  const canTrigger = () =>
    available() &&
    !options.composing() &&
    selection().start === selection().end &&
    validSelection(text(), selection());
  const canRecall = () => active() && options.empty();
  const close = () => mode.set(null);
  let inserted: string | undefined;
  const replace = (edit: Selection & { text: string }, suggest?: 'marker' | 'directory') => {
    const editor = input();
    if (!editor) return;
    inserted =
      text().slice(0, edit.start) +
      sessionMentions(edit.text).text.replace(/\r\n?/g, '\n') +
      text().slice(edit.end);
    if (suggest) {
      cursor.set(null);
      mode.set({ source: inserted, fileStart: suggest === 'directory' ? edit.start : undefined });
    } else close();
    options.insert(edit, edit.text);
  };
  const changed = (value: string) => {
    if (value !== inserted) {
      cursor.set(null);
      const previous = mode();
      const fileStart = previous && previous !== 'history' ? previous.fileStart : undefined;
      mode.set(
        ready()
          ? {
              source: value,
              fileStart:
                fileStart !== undefined && value[fileStart] === '@' ? fileStart : undefined,
            }
          : null,
      );
    }
    inserted = undefined;
  };
  const select = (range: Selection) => {
    const old = caret();
    if (old && old.start === range.start && old.end === range.end) return;
    caret.set(range);
    const current = cursor();
    if (current && current.text === options.source())
      cursor.set(touchPromptHistoryCursor(current, options.source(), range));
  };
  const trigger = (marker: Marker) => {
    if (!canTrigger()) return;
    const source = text();
    const range = selection();
    const existing = draftCompletion(options.display(), range, completionToken);
    input()?.focus();
    if (existing && source[existing.start] === marker) {
      mode.set({ source });
      return;
    }
    const prefix = range.start && !/\s/.test(source[range.start - 1]) ? ' ' : '';
    const suffix = range.end < source.length && !/\s/.test(source[range.end]) ? ' ' : '';
    replace({ ...range, text: prefix + marker + suffix }, 'marker');
    if (suffix)
      input()?.setSelection(range.start + prefix.length + 1, range.start + prefix.length + 1);
  };
  const read = computed(() => {
    const m = mode();
    if (!m || !active()) return null;
    const source = text();
    const range = selection();
    if (range.start !== range.end || !validSelection(source, range)) return null;
    if (m === 'history') return canRecall() ? { kind: 'history' as const } : null;
    if (m.source !== source) return null;
    const token = draftCompletion(options.display(), range, completionToken);
    if (!token || token.query.length > 256) return null;
    backendKey();
    return {
      kind: 'lookup' as const,
      source,
      range,
      token,
      files: m.fileStart === token.start && token.kind === 'file',
      generation: generation()!,
    };
  });
  const primary = signal<Candidate[]>([]);
  const loaded = signal(false);
  const mention = computed(() => {
    const target = read();
    return target?.kind === 'lookup' && !target.files && target.token.kind === 'file'
      ? target
      : null;
  });
  const rows = computed(() => {
    const target = mention();
    if (!loaded() || !target) return primary();
    return distinguishSessions([
      ...primary(),
      ...otherComputerSessions(rootId, target.token.query),
    ]);
  });
  const highlight = signal<Candidate | null>(null);
  const index = computed(() => {
    const selected = highlight();
    if (!selected) return -1;
    return selected.kind === 'command'
      ? rows().findIndex(
          (row) => row.kind === 'command' && row.command.trigger === selected.command.trigger,
        )
      : rows().indexOf(selected);
  });
  let displayed: ReturnType<typeof read> = null;
  const status = signal('');
  let sources: ReturnType<typeof candidateSources> | undefined;
  let stopFiles: (() => void) | undefined;
  let busy = false;
  let pending: (() => Promise<void>) | undefined;
  async function drain() {
    if (busy) return;
    busy = true;
    try {
      while (pending) {
        const next = pending;
        pending = undefined;
        await next();
      }
    } finally {
      busy = false;
    }
  }
  const reset = () => {
    cursor.set(null);
    inserted = undefined;
    sources = undefined;
    close();
  };
  effect(() => {
    generation();
    reset();
  });
  effect(() => {
    if (!ready()) reset();
  });
  effect(() => {
    const target = read();
    loaded.set(false);
    displayed = target;
    highlight.set(null);
    pending = undefined;
    stopFiles?.();
    stopFiles = undefined;
    status.set('');
    if (!target) {
      primary.set([]);
      // A deletion can arrive before UIKit moves the caret into the shorter text.
      if (!options.composing() && (!mode() || validSelection(text(), selection())))
        sources = undefined;
      return;
    }
    if (target.kind === 'history') {
      primary.set(
        options
          .history()
          .slice(-12)
          .reverse()
          .map((value) => ({ kind: 'history', title: sessionMentions(value).text, text: value })),
      );
      return;
    }
    const { token, generation } = target;
    const current = () => displayed === target && read() === target;
    const commands = options.commands();
    const local = token.kind === 'slash' ? slashCandidates(token, commands, []) : [];
    primary.set(local);
    const lookup = (sources ??= candidateSources(rootId, sessionId));
    const timer = setTimeout(() => {
      if (!current()) return;
      status.set(tr('Loading…'));
      const request = {
        token,
        generation,
        backend: options.backend(),
        endpoints: activeHostInfo(rootId)!.endpoints,
      };
      const update = (value: Candidate[], done: boolean, error?: unknown) => {
        if (!current()) return;
        primary.set(value);
        loaded.set(done);
        if (error !== undefined) console.warn('Composer suggestions', error);
        status.set(
          error !== undefined
            ? tr('Could not load suggestions.')
            : done
              ? rows().length
                ? ''
                : tr('No matches')
              : tr('Loading…'),
        );
      };
      if (target.files) {
        stopFiles = fileCandidates(rootId, sessionId, request, update);
        return;
      }
      pending = async () => {
        if (!current()) return;
        const results = await Promise.allSettled(lookup(request, commands, current));
        if (!current()) return;
        const error = results.find((result) => result.status === 'rejected');
        const values = results.flatMap((result) =>
          result.status === 'fulfilled' ? result.value : [],
        );
        if (error) values.unshift(...local);
        update(values, true, error?.reason);
      };
      void drain();
    }, 160);
    return () => clearTimeout(timer);
  });
  cleanup(() => {
    displayed = null;
    pending = undefined;
    stopFiles?.();
    close();
  });
  const recall = (value: string, next: PromptHistoryCursor | null) => {
    replace({ start: 0, end: text().length, text: value });
    cursor.set(next);
  };
  const directions = () => {
    const range = selection();
    if (
      !active() ||
      read() ||
      range.start !== range.end ||
      !validSelection(text(), range) ||
      (!cursor() && !options.empty())
    )
      return null;
    return promptHistoryDirections(options.history(), cursor(), options.source(), range);
  };
  const step = (delta: -1 | 1) => {
    if (!directions()?.[delta < 0 ? 'up' : 'down']) return;
    const result = stepPromptHistory(options.history(), cursor(), options.source(), delta);
    if (result) recall(result.text, result.cursor);
  };
  effect(() => {
    const dirs = directions();
    if (dirs?.up) cleanup(keymap.bind('up', () => step(-1), { when: 'always', repeat: true }));
    if (dirs?.down) cleanup(keymap.bind('down', () => step(1), { when: 'always', repeat: true }));
  });
  const choose = (candidate: Candidate) => {
    const target = read();
    if (!target || target !== displayed || !rows().includes(candidate)) return;
    if (target.kind === 'history') {
      if (candidate.kind === 'history' && canRecall()) recall(candidate.text, null);
      return;
    }
    const { source, range, token } = target;
    switch (candidate.kind) {
      case 'command':
        replace({ ...token, text: '' });
        candidate.command.run();
        break;
      case 'template':
        replace(promptTemplateEdit(source, range, token, candidate.text));
        break;
      case 'session':
      case 'insert':
        replace(referenceEdit(source, range, token, candidate.text));
        break;
      case 'directory':
        replace({ ...token, text: candidate.text }, 'directory');
        break;
    }
  };
  return {
    index,
    highlight,
    focused,
    caret,
    selection,
    changed,
    select,
    trigger,
    canRecall,
    canTrigger,
    close,
    rows,
    status,
    choose,
    mention,
    searchFiles: () => {
      const target = mention();
      if (target) mode.set({ source: target.source, fileStart: target.token.start });
    },
    visible: () => !!read() && (!!mention() || !!rows().length || !!status()),
    history: () => {
      if (canRecall()) mode.set(mode() === 'history' ? null : 'history');
    },
  };
}

type Suggestions = ReturnType<typeof createSuggestions>;
export function SuggestionList(props: { state: Suggestions; maxHeight: number }) {
  const s = props.state;
  let scroll: ScrollRef | undefined;
  const move = (delta: number) => {
    const rows = s.rows();
    const i = s.index();
    const next = i < 0 && delta < 0 ? rows.length - 1 : (i + delta + rows.length) % rows.length;
    s.highlight.set(rows[next]);
  };
  cleanup(keymap.bind('escape', s.close, { when: 'always' }));
  effect(() => {
    if (!s.rows().length) return;
    cleanup(keymap.bind('up', () => move(-1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { when: 'always', repeat: true }));
  });
  effect(() => {
    const selected = s.rows()[s.index()];
    if (selected) cleanup(keymap.bind('enter', () => s.choose(selected), { when: 'always' }));
  });
  const fade = reduceMotion()
    ? undefined
    : createMotion({ enter: 'fadeIn', duration: motion.fast });
  const rowHeight = () =>
    Math.max(
      44,
      Math.ceil(
        (type.subheadline.lineHeight + (s.mention() ? type.caption.lineHeight : 0)) * fontScale(),
      ) + 8,
    );
  const header = () => !!s.mention() && props.maxHeight >= 44 + rowHeight();
  effect(() => scroll?.scrollTo({ y: Math.max(0, s.index()) * rowHeight(), animated: false }));
  const message = () => (s.status() === tr('Loading…') && s.rows().length ? '' : s.status());
  return (
    <View
      style={{
        ...fade?.style,
        backgroundColor: token('surface-elevated'),
        borderColor: token('border'),
        borderWidth: 0.5,
        borderRadius: 16,
        marginBottom: 4,
        flexDirection: header() ? 'column' : 'row',
        overflow: 'hidden',
      }}
    >
      <If when={header()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            height: 44,
            paddingLeft: 12,
            paddingRight: 44,
          }}
        >
          <Text
            style={{
              ...type.subheadline,
              fontWeight: '600',
              color: token('foreground'),
              flex: 1,
              numberOfLines: 1,
            }}
          >
            @ {tr('Chats')}
          </Text>
          <Button
            onPress={s.searchFiles}
            accessibilityLabel={tr('Search files')}
            style={{ height: 44, paddingHorizontal: 8, justifyContent: 'center' }}
          >
            <Text style={{ ...type.footnote, color: token('primary') }}>{tr('Search files')}</Text>
          </Button>
        </View>
      </If>
      <Scroll
        ref={(ref) => (scroll = ref)}
        keyboardShouldPersistTaps="always"
        style={{
          flex: header() ? undefined : 1,
          height:
            rowHeight() *
            Math.min(
              s.rows().length + (message() ? 1 : 0),
              Math.max(1, Math.floor((props.maxHeight - (header() ? 44 : 0)) / rowHeight())),
            ),
        }}
      >
        <Each of={s.rows()} key={(row) => row}>
          {(row) => (
            <Button
              accessibilityLabel={[row().title, row().detail].filter(Boolean).join(', ')}
              onPress={() => s.choose(row())}
              style={{
                backgroundColor: s.rows()[s.index()] === row() ? token('row-pressed') : undefined,
                height: rowHeight(),
                flexDirection: s.mention() ? 'column' : 'row',
                alignItems: s.mention() ? 'stretch' : 'center',
                justifyContent: s.mention() ? 'center' : 'flex-start',
                paddingHorizontal: 12,
                gap: s.mention() ? 0 : 8,
              }}
            >
              <Text
                style={{
                  ...type.subheadline,
                  fontWeight: '600',
                  color: token('foreground'),
                  flexShrink: 1,
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {row().title}
              </Text>
              <If when={row().detail}>
                <Text
                  style={{
                    ...(s.mention() ? type.caption : type.footnote),
                    color: token('muted-foreground'),
                    maxWidth: s.mention() ? '100%' : '43%',
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {row().detail}
                </Text>
              </If>
            </Button>
          )}
        </Each>
        <If when={message()}>
          <View style={{ height: rowHeight(), justifyContent: 'center', paddingLeft: 12 }}>
            <Text style={{ ...type.footnote, color: token('muted-foreground'), numberOfLines: 1 }}>
              {message()}
            </Text>
          </View>
        </If>
      </Scroll>
      <If when={!!s.mention() && !header()}>
        <Button
          onPress={s.searchFiles}
          accessibilityLabel={tr('Search files')}
          style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
        >
          <Icon name="folder" color={token('primary')} size={18} />
        </Button>
      </If>
      <Button
        accessibilityLabel={tr('Close')}
        onPress={s.close}
        style={{
          ...(header() && { position: 'absolute', top: 0, right: 0 }),
          width: 44,
          height: 44,
          alignItems: 'center',
          justifyContent: 'center',
        }}
      >
        <Icon name="close" color={token('muted-foreground')} size={16} />
      </Button>
    </View>
  );
}
