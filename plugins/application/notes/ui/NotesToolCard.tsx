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

import { signal, Text, View } from 'nsh';
import { DiffView } from 'nsh/base';
import type { UiToolProps } from '../../../../packages/plugin-sdk/src/workbench.js';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { activityFailure } from '../../../../products/maka/workbench/app/toolActivityPresentation';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  lookRadius,
  resolveControlFocusStyle,
  resolveFocusRingStyle,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { formatNoteUri } from './store';

export type NotesToolMethod = 'list' | 'search' | 'read' | 'write' | 'applyPatch';

export interface NotesToolCardProps extends UiToolProps {
  readonly method: NotesToolMethod;
  openNote(uri: string, sessionId: string): void;
}

interface ParsedNoteDoc {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly content: string;
  readonly revision: string;
}

interface ParsedNoteSummary {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
  readonly status: string;
  readonly tags: readonly string[];
}

const PREVIEW_LINE_LIMIT = 10;
const LIST_ITEM_LIMIT = 12;

const record = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;

function noteUri(id: string, rawUri?: unknown): string {
  return typeof rawUri === 'string' && rawUri.startsWith('note://') ? rawUri : formatNoteUri(id);
}

function parseNoteDoc(raw: unknown): ParsedNoteDoc | null {
  const obj = record(raw);
  if (!obj || typeof obj.id !== 'string' || !obj.id.trim()) return null;
  const id = obj.id;
  const title = typeof obj.title === 'string' && obj.title.trim() ? obj.title.trim() : id;
  return {
    id,
    title,
    uri: noteUri(id, obj.uri),
    content: typeof obj.content === 'string' ? obj.content : '',
    revision: typeof obj.revision === 'string' ? obj.revision : '',
  };
}

function parseNoteSummary(raw: unknown): ParsedNoteSummary | null {
  const obj = record(raw);
  if (!obj || typeof obj.id !== 'string' || !obj.id.trim()) return null;
  const id = obj.id;
  const title = typeof obj.title === 'string' && obj.title.trim() ? obj.title.trim() : id;
  const tags = Array.isArray(obj.tags)
    ? obj.tags.filter((tag): tag is string => typeof tag === 'string' && tag.trim().length > 0)
    : [];
  return {
    id,
    title,
    uri: noteUri(id, obj.uri),
    status: typeof obj.status === 'string' ? obj.status : '',
    tags,
  };
}

function unwrapEnvelope(
  value: unknown,
  isError: boolean,
): { kind: 'failed'; message: string } | { kind: 'completed'; value: unknown } | { kind: 'raw' } {
  const obj = record(value);
  if (isError || obj?.kind === 'failed') {
    const failure = activityFailure(value);
    if (failure?.kind === 'failure') return { kind: 'failed', message: failure.message };
    if (isError) return { kind: 'raw' };
  }
  if (obj?.kind === 'completed' && 'value' in obj) {
    return { kind: 'completed', value: obj.value };
  }
  if (obj) {
    return { kind: 'completed', value: obj };
  }
  return { kind: 'raw' };
}

function countLines(text: string): number {
  if (!text) return 0;
  const lines = text.split('\n');
  return lines.at(-1) === '' ? lines.length - 1 : lines.length;
}

function r(theme: ResolvedTheme, n: number) {
  return theme.terminal ? 0 : lookRadius(theme.look, n);
}

function captionText(theme: ResolvedTheme) {
  return {
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}

function bodyText(theme: ResolvedTheme) {
  return {
    fontSize: FONT_SIZES.body,
    lineHeight: theme.terminal ? 16 : 24,
  };
}

function codeText(theme: ResolvedTheme) {
  return {
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}

function Badge(props: { label: string; tone?: 'success' | 'warning' | 'muted' }) {
  const theme = () => useResolvedTheme();
  const color = () =>
    props.tone === 'success'
      ? resolveSurfaceStatusForeground(theme(), 'panel', 'success')
      : props.tone === 'warning'
        ? resolveSurfaceStatusForeground(theme(), 'panel', 'warning')
        : theme().surfaces.panel.foregrounds.secondary;
  return (
    <View
      style={{
        paddingHorizontal: 7,
        paddingVertical: 1,
        borderRadius: theme().terminal ? 0 : PILL,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.line,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <Text style={[{ ...captionText(theme()), color: color() }, { userSelect: 'none' }]}>
        {props.label}
      </Text>
    </View>
  );
}

function FailureNotice(props: { message: string }) {
  const theme = () => useResolvedTheme();
  const dangerColor = () => resolveSurfaceStatusForeground(theme(), 'group', 'danger');
  return (
    <View style={{ gap: 4, minWidth: 0 }}>
      <Text style={[{ ...captionText(theme()), color: dangerColor() }, { userSelect: 'none' }]}>
        {tr('Tool failed')}
      </Text>
      <Text style={[{ ...bodyText(theme()), color: dangerColor() }, { userSelect: 'text' }]}>
        {props.message}
      </Text>
    </View>
  );
}

function WarningNotice(props: { text: string }) {
  const theme = () => useResolvedTheme();
  return (
    <Text
      style={[
        {
          ...captionText(theme()),
          color: resolveSurfaceStatusForeground(theme(), 'group', 'warning'),
        },
        { userSelect: 'none' },
      ]}
    >
      {props.text}
    </Text>
  );
}

function LiteralFallback(props: { field: 'arguments' | 'result'; value: unknown }) {
  const theme = () => useResolvedTheme();
  const formatted = () =>
    typeof props.value === 'string'
      ? props.value
      : (JSON.stringify(props.value, null, 2) ?? String(props.value));
  return (
    <View
      style={{
        paddingHorizontal: 10,
        paddingVertical: 8,
        backgroundColor: theme().surfaces.panel.background,
        borderRadius: r(theme(), 8),
        gap: 4,
        minWidth: 0,
      }}
    >
      <Text
        style={[
          {
            fontSize: FONT_SIZES.small,
            lineHeight: 20,
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().surfaces.panel.foregrounds.muted,
          },
          { userSelect: 'none' },
        ]}
      >
        {props.field === 'arguments' ? tr('Original arguments') : tr('Original result')}
      </Text>
      <Text
        style={[
          codeText(theme()),
          { color: theme().surfaces.panel.foregrounds.text, userSelect: 'text' },
        ]}
      >
        {formatted()}
      </Text>
    </View>
  );
}

function NoteHeaderCard(props: {
  title: string;
  id?: string;
  uri?: string;
  badge?: string;
  badgeTone?: 'success' | 'warning' | 'muted';
  meta?: string;
  onOpen?: () => void;
}) {
  const theme = () => useResolvedTheme();
  const showId = () => !!props.id && props.id !== props.title;
  const subtitle = () => [showId() ? props.id : '', props.meta ?? ''].filter(Boolean).join(' · ');
  const rowStyle = () => ({
    minHeight: 0,
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    justifyContent: 'flex-start' as const,
    gap: 8,
    paddingHorizontal: 10,
    paddingVertical: 7,
    borderRadius: r(theme(), 8),
    borderWidth: theme().geometry.lineWidth,
    borderColor: theme().colors.line,
    backgroundColor: theme().surfaces.panel.background,
    minWidth: 0,
  });

  const body = (interactive: boolean) => (
    <>
      <Icon
        name="note"
        size={14}
        color={
          interactive
            ? theme().surfaces.panel.foregrounds.accentText
            : theme().surfaces.panel.foregrounds.muted
        }
      />
      <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
        <Text
          style={[
            {
              ...bodyText(theme()),
              color: theme().surfaces.panel.foregrounds.text,
              fontWeight: FONT_WEIGHTS.medium,
            },
            {
              numberOfLines: 1,
              textOverflow: 'ellipsis',
              ...(interactive ? {} : { userSelect: 'text' }),
            },
          ]}
        >
          {props.title}
        </Text>
        <If when={subtitle().length > 0}>
          <Text
            style={[
              { ...captionText(theme()), color: theme().surfaces.panel.foregrounds.muted },
              {
                numberOfLines: 1,
                textOverflow: 'ellipsis',
                ...(interactive ? {} : { userSelect: 'text' }),
              },
            ]}
          >
            {subtitle()}
          </Text>
        </If>
      </View>
      <If when={!!props.badge}>
        <Badge label={props.badge!} tone={props.badgeTone} />
      </If>
      <If when={interactive}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            paddingHorizontal: 8,
            paddingVertical: 3,
            borderRadius: r(theme(), 6),
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
            backgroundColor: theme().surfaces.panel.states.hover,
          }}
        >
          <Text
            style={[
              { ...captionText(theme()), color: theme().surfaces.panel.foregrounds.accentText },
              { userSelect: 'none' },
            ]}
          >
            {tr('Open')}
          </Text>
          <Icon name="arrow" size={11} color={theme().surfaces.panel.foregrounds.accentText} />
        </View>
      </If>
    </>
  );

  return (
    <If when={!!props.onOpen} else={<View style={rowStyle()}>{body(false)}</View>}>
      <Button
        emphasis="subtle"
        surface="panel"
        size="sm"
        accessibilityLabel={`${tr('Open note')}: ${props.title}`}
        onPress={() => props.onOpen?.()}
        focusStyle={resolveControlFocusStyle(theme())}
        style={rowStyle()}
      >
        {body(true)}
      </Button>
    </If>
  );
}

function ContentPreview(props: { content: string }) {
  const theme = () => useResolvedTheme();
  const expanded = signal(false);
  const lines = () => {
    if (!props.content) return [];
    const parts = props.content.split('\n');
    if (parts.at(-1) === '') parts.pop();
    return parts;
  };
  const totalLines = () => lines().length;
  const truncated = () => totalLines() > PREVIEW_LINE_LIMIT;
  const visibleText = () =>
    expanded() || !truncated() ? props.content : lines().slice(0, PREVIEW_LINE_LIMIT).join('\n');

  return (
    <If
      when={props.content.length > 0}
      else={
        <Text
          style={[
            { ...captionText(theme()), color: theme().surfaces.group.foregrounds.muted },
            { userSelect: 'none' },
          ]}
        >
          {tr('Empty note.')}
        </Text>
      }
    >
      <View style={{ gap: 6, minWidth: 0 }}>
        <View
          style={{
            paddingHorizontal: 10,
            paddingVertical: 8,
            borderRadius: r(theme(), 8),
            backgroundColor: theme().surfaces.panel.background,
            minWidth: 0,
          }}
        >
          <Text
            style={[
              { ...codeText(theme()), color: theme().surfaces.panel.foregrounds.text },
              { userSelect: 'text' },
            ]}
          >
            {visibleText()}
          </Text>
        </View>
        <If when={truncated()}>
          <Button
            emphasis="quiet"
            surface="group"
            size="sm"
            focusStyle={resolveFocusRingStyle(theme())}
            onPress={() => expanded.set(!expanded())}
            style={{
              minHeight: 0,
              alignSelf: 'flex-start',
              paddingHorizontal: 6,
              paddingVertical: 2,
              borderRadius: r(theme(), 6),
            }}
          >
            <Text
              style={[
                { ...captionText(theme()), color: theme().surfaces.group.foregrounds.accentText },
                { userSelect: 'none' },
              ]}
            >
              {expanded()
                ? tr('Show fewer lines')
                : tr('Show all {count} lines', { count: totalLines() })}
            </Text>
          </Button>
        </If>
      </View>
    </If>
  );
}

function PatchDiffBlock(props: { oldString: string; newString: string; userScroll(): void }) {
  const theme = () => useResolvedTheme();
  const height = signal(72);
  let previousOffset = 0;
  const lineHeight = () => (theme().terminal ? 16 : 20);
  return (
    <If
      when={props.oldString !== props.newString}
      else={
        <Text style={{ ...captionText(theme()), color: theme().surfaces.group.foregrounds.muted }}>
          {tr('No text changes')}
        </Text>
      }
    >
      <View accessibilityLabel={tr('File changes')}>
        <DiffView
          language="note.md"
          oldValue={props.oldString}
          newValue={props.newString}
          layout="unified"
          indicators="classic"
          lineNumbers={false}
          fontSize={FONT_SIZES.secondary}
          lineHeight={lineHeight()}
          softWrap
          style={{ height: height(), borderRadius: r(theme(), 6), overflow: 'hidden' }}
          onScroll={({ offset, contentSize }) => {
            if (contentSize.height > 0)
              height.set(Math.min(240, Math.max(lineHeight(), contentSize.height)));
            if (offset.y !== previousOffset) {
              previousOffset = offset.y;
              props.userScroll();
            }
          }}
        />
      </View>
    </If>
  );
}

function NoteListResult(props: {
  notes: readonly ParsedNoteSummary[];
  folders: readonly string[];
  sessionId: string;
  openNote(uri: string, sessionId: string): void;
}) {
  const theme = () => useResolvedTheme();
  const showAll = signal(false);
  const visibleNotes = () =>
    showAll() || props.notes.length <= LIST_ITEM_LIMIT
      ? props.notes
      : props.notes.slice(0, LIST_ITEM_LIMIT);
  const summaryParts = () =>
    [
      tr('{count} notes', { count: props.notes.length }),
      props.folders.length > 0 ? tr('{count} folders', { count: props.folders.length }) : '',
    ]
      .filter(Boolean)
      .join(' · ');

  return (
    <View style={{ gap: 8, minWidth: 0 }}>
      <Text
        style={[
          { ...captionText(theme()), color: theme().surfaces.group.foregrounds.muted },
          { userSelect: 'none' },
        ]}
      >
        {summaryParts()}
      </Text>
      <If
        when={props.notes.length > 0}
        else={
          <Text
            style={[
              { ...captionText(theme()), color: theme().surfaces.group.foregrounds.secondary },
              { userSelect: 'none' },
            ]}
          >
            {tr('No matching notes')}
          </Text>
        }
      >
        <View style={{ gap: 4, minWidth: 0 }}>
          <Each of={visibleNotes()} key={(item) => item.id}>
            {(item) => {
              const showId = () => item().id !== item().title;
              return (
                <Button
                  emphasis="subtle"
                  surface="panel"
                  size="sm"
                  accessibilityLabel={`${tr('Open note')}: ${item().title}`}
                  onPress={() => props.openNote(item().uri, props.sessionId)}
                  focusStyle={resolveFocusRingStyle(theme())}
                  style={{
                    minHeight: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 8,
                    paddingHorizontal: 8,
                    paddingVertical: 6,
                    borderRadius: r(theme(), 8),
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    backgroundColor: theme().surfaces.panel.background,
                    minWidth: 0,
                  }}
                >
                  <Icon
                    name="note"
                    size={14}
                    color={theme().surfaces.panel.foregrounds.accentText}
                  />
                  <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                    <Text
                      style={[
                        { ...bodyText(theme()), color: theme().surfaces.panel.foregrounds.text },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {item().title}
                    </Text>
                    <If when={showId() || item().tags.length > 0}>
                      <Text
                        style={[
                          {
                            ...captionText(theme()),
                            color: theme().surfaces.panel.foregrounds.muted,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {[
                          showId() ? item().id : '',
                          item()
                            .tags.map((t) => `#${t}`)
                            .join(' '),
                        ]
                          .filter(Boolean)
                          .join(' · ')}
                      </Text>
                    </If>
                  </View>
                  <If when={item().status.length > 0}>
                    <Badge label={item().status} tone="muted" />
                  </If>
                  <Icon name="arrow" size={12} color={theme().surfaces.panel.foregrounds.muted} />
                </Button>
              );
            }}
          </Each>
        </View>
      </If>
      <If when={props.notes.length > LIST_ITEM_LIMIT && !showAll()}>
        <Button
          emphasis="quiet"
          surface="group"
          size="sm"
          focusStyle={resolveFocusRingStyle(theme())}
          onPress={() => showAll.set(true)}
          style={{
            minHeight: 0,
            alignSelf: 'flex-start',
            paddingHorizontal: 6,
            paddingVertical: 2,
            borderRadius: r(theme(), 6),
          }}
        >
          <Text
            style={[
              { ...captionText(theme()), color: theme().surfaces.group.foregrounds.accentText },
              { userSelect: 'none' },
            ]}
          >
            {tr('Show all ({count})', { count: props.notes.length })}
          </Text>
        </Button>
      </If>
      <If when={props.folders.length > 0}>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, minWidth: 0 }}>
          <Each of={props.folders} key={(folder) => folder}>
            {(folder) => (
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  paddingHorizontal: 7,
                  paddingVertical: 2,
                  borderRadius: theme().terminal ? 0 : PILL,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                  backgroundColor: theme().surfaces.panel.background,
                }}
              >
                <Icon name="folder" size={12} color={theme().surfaces.panel.foregrounds.muted} />
                <Text
                  style={[
                    {
                      ...captionText(theme()),
                      color: theme().surfaces.panel.foregrounds.secondary,
                    },
                    { userSelect: 'text' },
                  ]}
                >
                  {folder()}
                </Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function NotesToolArguments(props: NotesToolCardProps) {
  const theme = () => useResolvedTheme();
  // Suppress redundant arguments once a non-error result renders the canonical note card.
  const hasSuccessfulResult = () => !!props.tool.result && !props.tool.result.isError;
  const open = (id: string) =>
    props.openNote(id.startsWith('note://') ? id : formatNoteUri(id), props.sessionId);

  if (props.method === 'list' || props.method === 'search') {
    const querySummary = () => {
      const args = record(props.value);
      if (!args) return '';
      const parts: string[] = [];
      if (typeof args.query === 'string' && args.query.trim()) parts.push(args.query.trim());
      if (typeof args.folder === 'string' && args.folder.trim())
        parts.push(`folder:${args.folder.trim()}`);
      if (typeof args.tag === 'string' && args.tag.trim()) parts.push(`#${args.tag.trim()}`);
      if (typeof args.status === 'string' && args.status.trim())
        parts.push(`status:${args.status.trim()}`);
      return parts.join(' · ');
    };
    return (
      <If when={querySummary().length > 0}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            paddingHorizontal: 10,
            paddingVertical: 6,
            borderRadius: r(theme(), 8),
            backgroundColor: theme().surfaces.panel.background,
            minWidth: 0,
          }}
        >
          <Icon name="search" size={13} color={theme().surfaces.panel.foregrounds.muted} />
          <Text
            style={[
              { ...captionText(theme()), color: theme().surfaces.panel.foregrounds.muted },
              { userSelect: 'none' },
            ]}
          >
            {tr('Search query')}
          </Text>
          <Text
            style={[
              {
                ...codeText(theme()),
                color: theme().surfaces.panel.foregrounds.text,
                flex: 1,
                minWidth: 0,
              },
              { userSelect: 'text' },
            ]}
          >
            {querySummary()}
          </Text>
        </View>
      </If>
    );
  }

  if (props.method === 'applyPatch') {
    const parsed = () => {
      const args = record(props.value);
      if (!args) return null;
      const patch = typeof args.patch === 'string' ? args.patch.trim() : '';
      const moves = Array.isArray(args.moves)
        ? args.moves
            .map((m) => {
              const r = record(m);
              if (!r || typeof r.from !== 'string' || typeof r.to !== 'string') return null;
              return { from: r.from.trim(), to: r.to.trim() };
            })
            .filter((item): item is { from: string; to: string } => item !== null)
        : [];
      if (!patch && moves.length === 0) return null;
      return { patch, moves };
    };
    return (
      <If when={parsed() !== null} else={<LiteralFallback field="arguments" value={props.value} />}>
        <View style={{ gap: 8, minWidth: 0 }}>
          <If when={(parsed()?.moves.length ?? 0) > 0}>
            <View style={{ gap: 4, minWidth: 0 }}>
              <Each of={parsed()?.moves ?? []} key={(m) => `${m.from}->${m.to}`}>
                {(mv) => (
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      flexWrap: 'wrap',
                      gap: 6,
                      paddingHorizontal: 10,
                      paddingVertical: 6,
                      borderRadius: r(theme(), 8),
                      backgroundColor: theme().surfaces.panel.background,
                      minWidth: 0,
                    }}
                  >
                    <Text
                      style={[
                        {
                          ...codeText(theme()),
                          color: theme().surfaces.panel.foregrounds.secondary,
                        },
                        { userSelect: 'text' },
                      ]}
                    >
                      {mv().from}
                    </Text>
                    <Text
                      style={[
                        {
                          ...captionText(theme()),
                          color: theme().surfaces.panel.foregrounds.muted,
                        },
                        { userSelect: 'none' },
                      ]}
                    >
                      →
                    </Text>
                    <Text
                      style={[
                        { ...codeText(theme()), color: theme().surfaces.panel.foregrounds.text },
                        { userSelect: 'text' },
                      ]}
                    >
                      {mv().to}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </If>
          <If when={(parsed()?.patch.length ?? 0) > 0}>
            <ContentPreview content={parsed()!.patch} />
          </If>
        </View>
      </If>
    );
  }

  if (props.method === 'read') {
    const id = () => {
      const args = record(props.value);
      return typeof args?.id === 'string' && args.id.trim() ? args.id.trim() : '';
    };
    return (
      <If when={!hasSuccessfulResult()}>
        <If when={id().length > 0} else={<LiteralFallback field="arguments" value={props.value} />}>
          <NoteHeaderCard title={id()} onOpen={() => open(id())} />
        </If>
      </If>
    );
  }

  const writeAction = (): 'write' | 'patch' | 'move' => {
    const action = record(props.value)?.action;
    if (action === 'patch') return 'patch';
    if (action === 'move') return 'move';
    return 'write';
  };

  // props.method === 'write'
  {
    const parsedWrite = () => {
      const args = record(props.value);
      if (!args) return null;
      const id = typeof args.id === 'string' && args.id.trim() ? args.id.trim() : undefined;
      const title = typeof args.title === 'string' && args.title.trim() ? args.title.trim() : id;
      const content = typeof args.content === 'string' ? args.content : '';
      return { title: title || tr('Write note'), id, content };
    };
    const parsedPatch = () => {
      const args = record(props.value);
      if (
        !args ||
        typeof args.id !== 'string' ||
        typeof args.oldString !== 'string' ||
        typeof args.newString !== 'string'
      )
        return null;
      return {
        id: args.id.trim(),
        oldString: args.oldString,
        newString: args.newString,
        replaceAll: args.replaceAll === true,
      };
    };
    const parsedMove = () => {
      const args = record(props.value);
      if (!args || typeof args.id !== 'string' || typeof args.targetId !== 'string') return null;
      return { id: args.id.trim(), targetId: args.targetId.trim() };
    };
    return (
      <If
        when={writeAction() === 'patch'}
        else={
          <If
            when={writeAction() === 'move'}
            else={
              <If when={!hasSuccessfulResult()}>
                <If
                  when={parsedWrite() !== null}
                  else={<LiteralFallback field="arguments" value={props.value} />}
                >
                  <View style={{ gap: 8, minWidth: 0 }}>
                    <NoteHeaderCard
                      title={parsedWrite()!.title}
                      id={parsedWrite()!.id}
                      onOpen={parsedWrite()!.id ? () => open(parsedWrite()!.id!) : undefined}
                    />
                    <If when={parsedWrite()!.content.length > 0}>
                      <ContentPreview content={parsedWrite()!.content} />
                    </If>
                  </View>
                </If>
              </If>
            }
          >
            <If
              when={parsedMove() !== null}
              else={<LiteralFallback field="arguments" value={props.value} />}
            >
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  flexWrap: 'wrap',
                  gap: 6,
                  paddingHorizontal: 10,
                  paddingVertical: 7,
                  borderRadius: r(theme(), 8),
                  backgroundColor: theme().surfaces.panel.background,
                  minWidth: 0,
                }}
              >
                <Text
                  style={[
                    { ...codeText(theme()), color: theme().surfaces.panel.foregrounds.secondary },
                    { userSelect: 'text' },
                  ]}
                >
                  {parsedMove()!.id}
                </Text>
                <Text
                  style={[
                    { ...captionText(theme()), color: theme().surfaces.panel.foregrounds.muted },
                    { userSelect: 'none' },
                  ]}
                >
                  →
                </Text>
                <Text
                  style={[
                    { ...codeText(theme()), color: theme().surfaces.panel.foregrounds.text },
                    { userSelect: 'text' },
                  ]}
                >
                  {parsedMove()!.targetId}
                </Text>
              </View>
            </If>
          </If>
        }
      >
        <If
          when={parsedPatch() !== null}
          else={<LiteralFallback field="arguments" value={props.value} />}
        >
          <View style={{ gap: 8, minWidth: 0 }}>
            <If when={!hasSuccessfulResult() || parsedPatch()!.replaceAll}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, minWidth: 0 }}>
                <If when={!hasSuccessfulResult() && parsedPatch()!.id.length > 0}>
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <NoteHeaderCard
                      title={parsedPatch()!.id}
                      onOpen={() => open(parsedPatch()!.id)}
                    />
                  </View>
                </If>
                <If when={parsedPatch()!.replaceAll}>
                  <Badge label={tr('Replace all')} tone="muted" />
                </If>
              </View>
            </If>
            <PatchDiffBlock
              oldString={parsedPatch()!.oldString}
              newString={parsedPatch()!.newString}
              userScroll={props.userScroll}
            />
          </View>
        </If>
      </If>
    );
  }
}

function NotesToolResult(props: NotesToolCardProps) {
  const theme = () => useResolvedTheme();
  const envelope = () => unwrapEnvelope(props.value, !!props.tool.result?.isError);
  const open = (uri: string) => props.openNote(uri, props.sessionId);

  const renderCompleted = (payload: unknown) => {
    const obj = record(payload);

    if (props.method === 'list' || props.method === 'search') {
      if (!Array.isArray(obj?.notes)) return <LiteralFallback field="result" value={props.value} />;
      const notes = obj.notes
        .map(parseNoteSummary)
        .filter((item): item is ParsedNoteSummary => item !== null);
      const folders = Array.isArray(obj.folders)
        ? obj.folders.filter((f): f is string => typeof f === 'string' && f.trim().length > 0)
        : [];
      const snippets = obj.notes.flatMap((raw) => {
        const entry = record(raw);
        if (!entry || typeof entry.id !== 'string' || !Array.isArray(entry.matches)) return [];
        const id = entry.id;
        return entry.matches
          .map((m) => {
            const mr = record(m);
            if (!mr || typeof mr.line !== 'number' || typeof mr.snippet !== 'string') return null;
            return { id, line: mr.line, snippet: mr.snippet };
          })
          .filter((item): item is { id: string; line: number; snippet: string } => item !== null);
      });
      return (
        <View style={{ gap: 8, minWidth: 0 }}>
          <NoteListResult
            notes={notes}
            folders={folders}
            sessionId={props.sessionId}
            openNote={props.openNote}
          />
          <If when={snippets.length > 0}>
            <View style={{ gap: 4, minWidth: 0 }}>
              <Each of={snippets.slice(0, 8)} key={(s) => `${s.id}:${s.line}`}>
                {(hit) => (
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                      paddingHorizontal: 8,
                      paddingVertical: 4,
                      borderRadius: r(theme(), 6),
                      backgroundColor: theme().surfaces.panel.background,
                      minWidth: 0,
                    }}
                  >
                    <Text
                      style={[
                        { ...codeText(theme()), color: theme().surfaces.panel.foregrounds.muted },
                        { userSelect: 'none' },
                      ]}
                    >
                      {`${hit().id}:${hit().line}`}
                    </Text>
                    <Text
                      style={[
                        {
                          ...captionText(theme()),
                          color: theme().surfaces.panel.foregrounds.secondary,
                          flex: 1,
                          minWidth: 0,
                        },
                        { numberOfLines: 1, userSelect: 'text' },
                      ]}
                    >
                      {hit().snippet}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </If>
        </View>
      );
    }

    if (props.method === 'read') {
      if (!obj || !('note' in obj)) return <LiteralFallback field="result" value={props.value} />;
      if (obj.note === null) return <WarningNotice text={tr('Note not found')} />;
      const doc = parseNoteDoc(obj.note);
      if (!doc) return <LiteralFallback field="result" value={props.value} />;
      const lines = countLines(doc.content);
      const startLine = typeof obj.startLine === 'number' ? obj.startLine : null;
      const endLine = typeof obj.endLine === 'number' ? obj.endLine : null;
      const outlineItems = Array.isArray(obj.outline)
        ? obj.outline
            .map((h) => {
              const hr = record(h);
              if (!hr || typeof hr.level !== 'number' || typeof hr.text !== 'string') return null;
              return `${'#'.repeat(Math.max(1, Math.min(6, hr.level)))} ${hr.text}`;
            })
            .filter((s): s is string => s !== null)
        : [];
      const rangeMeta =
        startLine !== null && endLine !== null && endLine >= startLine
          ? `L${startLine}-L${endLine}`
          : lines > 0
            ? tr('tool.code_lines_count', { count: lines })
            : undefined;
      return (
        <View style={{ gap: 8, minWidth: 0 }}>
          <NoteHeaderCard
            title={doc.title}
            id={doc.id}
            uri={doc.uri}
            meta={rangeMeta}
            onOpen={() => open(doc.uri)}
          />
          <If when={doc.content.length > 0}>
            <ContentPreview content={doc.content} />
          </If>
          <If when={doc.content.length === 0 && outlineItems.length > 0}>
            <ContentPreview content={outlineItems.join('\n')} />
          </If>
        </View>
      );
    }

    if (props.method === 'applyPatch') {
      if (obj?.kind === 'applied' && Array.isArray(obj.changes)) {
        const changes = obj.changes.map((entry) => record(entry)).filter(Boolean) as Record<
          string,
          unknown
        >[];
        return (
          <View style={{ gap: 8, minWidth: 0 }}>
            <Each of={changes} key={(c, idx) => `${String(c.kind)}:${idx}`}>
              {(change) => {
                const kind = String(change().kind ?? '');
                if (kind === 'deleted') {
                  const rawId = change().id;
                  const id = typeof rawId === 'string' ? rawId : '';
                  return (
                    <NoteHeaderCard
                      title={id}
                      id={id}
                      badge={tr('Delete note')}
                      badgeTone="muted"
                    />
                  );
                }
                const doc = parseNoteDoc(change().note);
                if (!doc) return <LiteralFallback field="result" value={change()} />;
                const badge =
                  kind === 'added'
                    ? tr('Note created')
                    : kind === 'moved'
                      ? tr('Note moved')
                      : tr('Note updated');
                const lines = countLines(doc.content);
                return (
                  <NoteHeaderCard
                    title={doc.title}
                    id={doc.id}
                    uri={doc.uri}
                    badge={badge}
                    badgeTone="success"
                    meta={lines > 0 ? tr('tool.code_lines_count', { count: lines }) : undefined}
                    onOpen={() => open(doc.uri)}
                  />
                );
              }}
            </Each>
          </View>
        );
      }
      if (obj?.kind === 'conflict') {
        const current = parseNoteDoc(obj.current);
        return current ? (
          <NoteHeaderCard
            title={current.title}
            id={current.id}
            uri={current.uri}
            badge={tr('Note revision conflict')}
            badgeTone="warning"
            onOpen={() => open(current.uri)}
          />
        ) : (
          <WarningNotice text={tr('Note revision conflict')} />
        );
      }
      if (obj?.kind === 'not_found') {
        return <WarningNotice text={tr('Note not found')} />;
      }
      return <LiteralFallback field="result" value={props.value} />;
    }

    if (props.method === 'write') {
      if (
        obj?.kind === 'created' ||
        obj?.kind === 'updated' ||
        obj?.kind === 'patched' ||
        obj?.kind === 'moved'
      ) {
        const doc = parseNoteDoc(obj.note);
        if (!doc) return <LiteralFallback field="result" value={props.value} />;
        const lines = countLines(doc.content);
        const badge =
          obj.kind === 'created'
            ? tr('Note created')
            : obj.kind === 'moved'
              ? tr('Note moved')
              : tr('Note updated');
        const showPreview = obj.kind === 'created' || obj.kind === 'updated';
        return (
          <View style={{ gap: 8, minWidth: 0 }}>
            <NoteHeaderCard
              title={doc.title}
              id={doc.id}
              uri={doc.uri}
              badge={badge}
              badgeTone="success"
              meta={lines > 0 ? tr('tool.code_lines_count', { count: lines }) : undefined}
              onOpen={() => open(doc.uri)}
            />
            <If when={showPreview && doc.content.length > 0}>
              <ContentPreview content={doc.content} />
            </If>
          </View>
        );
      }
      if (obj?.kind === 'conflict') {
        const current = parseNoteDoc(obj.current);
        return current ? (
          <NoteHeaderCard
            title={current.title}
            id={current.id}
            uri={current.uri}
            badge={tr('Note revision conflict')}
            badgeTone="warning"
            onOpen={() => open(current.uri)}
          />
        ) : (
          <WarningNotice text={tr('Note revision conflict')} />
        );
      }
      if (obj?.kind === 'not_found') {
        return <WarningNotice text={tr('Note not found')} />;
      }
      return <LiteralFallback field="result" value={props.value} />;
    }

    return <LiteralFallback field="result" value={props.value} />;
  };

  return (
    <If
      when={envelope().kind === 'failed'}
      else={
        <If
          when={envelope().kind === 'completed'}
          else={<LiteralFallback field="result" value={props.value} />}
        >
          {(() => {
            const env = envelope();
            return env.kind === 'completed' ? renderCompleted(env.value) : null;
          })()}
        </If>
      }
    >
      <FailureNotice
        message={(() => {
          const env = envelope();
          return env.kind === 'failed' ? env.message : '';
        })()}
      />
    </If>
  );
}

export function NotesToolCard(props: NotesToolCardProps) {
  return props.field === 'arguments' ? (
    <NotesToolArguments {...props} />
  ) : (
    <NotesToolResult {...props} />
  );
}
