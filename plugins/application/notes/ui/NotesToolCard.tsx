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
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  codeTextStyle,
  controlFocusStyle,
  fontWeights,
  lineWidth,
  PILL,
  quietFocusStyle,
  radius,
  sectionHeaderTextStyle,
  stateLayer,
} from '../../../../products/maka/workbench/app/ui';
import { formatNoteUri } from './store';

export type NotesToolMethod = 'list' | 'read' | 'write' | 'create' | 'edit' | 'patch' | 'moveNote';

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
  if (obj?.kind === 'failed' && typeof obj.message === 'string') {
    return { kind: 'failed', message: obj.message };
  }
  if (isError) {
    const message =
      typeof value === 'string'
        ? value
        : typeof obj?.message === 'string'
          ? obj.message
          : typeof obj?.text === 'string'
            ? obj.text
            : '';
    if (message.trim()) return { kind: 'failed', message };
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

function Badge(props: { label: string; tone?: 'success' | 'warning' | 'muted' }) {
  const color = () =>
    props.tone === 'success' ? C.success : props.tone === 'warning' ? C.warning : C.secondary;
  return (
    <View
      style={{
        paddingHorizontal: 7,
        paddingVertical: 1,
        borderRadius: PILL,
        borderWidth: lineWidth(),
        borderColor: C.line,
        backgroundColor: C.background,
      }}
    >
      <Text style={[{ ...captionTextStyle, color: color() }, { userSelect: 'none' }]}>
        {props.label}
      </Text>
    </View>
  );
}

function FailureNotice(props: { message: string }) {
  return (
    <View style={{ gap: 4, minWidth: 0 }}>
      <Text style={[{ ...captionTextStyle, color: C.danger }, { userSelect: 'none' }]}>
        {tr('Tool failed')}
      </Text>
      <Text style={[{ ...bodyTextStyle, color: C.danger }, { userSelect: 'text' }]}>
        {props.message}
      </Text>
    </View>
  );
}

function WarningNotice(props: { text: string }) {
  return (
    <Text style={[{ ...captionTextStyle, color: C.warning }, { userSelect: 'none' }]}>
      {props.text}
    </Text>
  );
}

function LiteralFallback(props: { field: 'arguments' | 'result'; value: unknown }) {
  const formatted = () =>
    typeof props.value === 'string'
      ? props.value
      : (JSON.stringify(props.value, null, 2) ?? String(props.value));
  return (
    <View
      style={{
        paddingHorizontal: 10,
        paddingVertical: 8,
        backgroundColor: C.background,
        borderRadius: radius(8),
        gap: 4,
        minWidth: 0,
      }}
    >
      <Text style={[sectionHeaderTextStyle(), { userSelect: 'none' }]}>
        {props.field === 'arguments' ? tr('Original arguments') : tr('Original result')}
      </Text>
      <Text style={[codeTextStyle, { color: C.text, userSelect: 'text' }]}>{formatted()}</Text>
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
  const showId = () => !!props.id && props.id !== props.title;
  const subtitle = () => [showId() ? props.id : '', props.meta ?? ''].filter(Boolean).join(' · ');
  const rowStyle = () => ({
    flexDirection: 'row' as const,
    alignItems: 'center' as const,
    gap: 8,
    paddingHorizontal: 10,
    paddingVertical: 7,
    borderRadius: radius(8),
    borderWidth: lineWidth(),
    borderColor: C.line,
    backgroundColor: C.background,
    minWidth: 0,
  });

  const body = (interactive: boolean) => (
    <>
      <Icon name="note" size={14} color={interactive ? C.accent : C.muted} />
      <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
        <Text
          style={[
            { ...bodyTextStyle, color: C.text, fontWeight: fontWeights.medium },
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
              { ...captionTextStyle, color: C.muted },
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
            borderRadius: radius(6),
            borderWidth: lineWidth(),
            borderColor: C.line,
            backgroundColor: stateLayer('hover'),
          }}
        >
          <Text style={[{ ...captionTextStyle, color: C.accent }, { userSelect: 'none' }]}>
            {tr('Open')}
          </Text>
          <Icon name="arrow" size={11} color={C.accent} />
        </View>
      </If>
    </>
  );

  return (
    <If when={!!props.onOpen} else={<View style={rowStyle()}>{body(false)}</View>}>
      <Button
        surface="subtle"
        accessibilityLabel={`${tr('Open note')}: ${props.title}`}
        onPress={() => props.onOpen?.()}
        focusStyle={controlFocusStyle()}
        style={rowStyle()}
      >
        {body(true)}
      </Button>
    </If>
  );
}

function ContentPreview(props: { content: string }) {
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
        <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
          {tr('Empty note.')}
        </Text>
      }
    >
      <View style={{ gap: 6, minWidth: 0 }}>
        <View
          style={{
            paddingHorizontal: 10,
            paddingVertical: 8,
            borderRadius: radius(8),
            backgroundColor: C.background,
            minWidth: 0,
          }}
        >
          <Text style={[{ ...codeTextStyle, color: C.text }, { userSelect: 'text' }]}>
            {visibleText()}
          </Text>
        </View>
        <If when={truncated()}>
          <Button
            focusStyle={quietFocusStyle()}
            onPress={() => expanded.set(!expanded())}
            style={{
              alignSelf: 'flex-start',
              paddingHorizontal: 6,
              paddingVertical: 2,
              borderRadius: radius(6),
            }}
          >
            <Text style={[{ ...captionTextStyle, color: C.accent }, { userSelect: 'none' }]}>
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
  const height = signal(72);
  let previousOffset = 0;
  return (
    <If
      when={props.oldString !== props.newString}
      else={<Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No text changes')}</Text>}
    >
      <View accessibilityLabel={tr('File changes')}>
        <DiffView
          language="note.md"
          oldValue={props.oldString}
          newValue={props.newString}
          layout="unified"
          indicators="classic"
          lineNumbers={false}
          fontSize={codeTextStyle.fontSize}
          lineHeight={codeTextStyle.lineHeight}
          softWrap
          style={{ height: height(), borderRadius: radius(6), overflow: 'hidden' }}
          onScroll={({ offset, contentSize }) => {
            if (contentSize.height > 0)
              height.set(Math.min(240, Math.max(codeTextStyle.lineHeight, contentSize.height)));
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
      <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
        {summaryParts()}
      </Text>
      <If
        when={props.notes.length > 0}
        else={
          <Text style={[{ ...captionTextStyle, color: C.secondary }, { userSelect: 'none' }]}>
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
                  surface="subtle"
                  accessibilityLabel={`${tr('Open note')}: ${item().title}`}
                  onPress={() => props.openNote(item().uri, props.sessionId)}
                  focusStyle={quietFocusStyle()}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    paddingHorizontal: 8,
                    paddingVertical: 6,
                    borderRadius: radius(8),
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                    backgroundColor: C.background,
                    minWidth: 0,
                  }}
                >
                  <Icon name="note" size={14} color={C.accent} />
                  <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
                    <Text
                      style={[
                        { ...bodyTextStyle, color: C.text },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {item().title}
                    </Text>
                    <If when={showId() || item().tags.length > 0}>
                      <Text
                        style={[
                          { ...captionTextStyle, color: C.muted },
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
                  <Icon name="arrow" size={12} color={C.muted} />
                </Button>
              );
            }}
          </Each>
        </View>
      </If>
      <If when={props.notes.length > LIST_ITEM_LIMIT && !showAll()}>
        <Button
          focusStyle={quietFocusStyle()}
          onPress={() => showAll.set(true)}
          style={{
            alignSelf: 'flex-start',
            paddingHorizontal: 6,
            paddingVertical: 2,
            borderRadius: radius(6),
          }}
        >
          <Text style={[{ ...captionTextStyle, color: C.accent }, { userSelect: 'none' }]}>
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
                  borderRadius: PILL,
                  borderWidth: lineWidth(),
                  borderColor: C.line,
                  backgroundColor: C.background,
                }}
              >
                <Icon name="folder" size={12} color={C.muted} />
                <Text style={[{ ...captionTextStyle, color: C.secondary }, { userSelect: 'text' }]}>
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
  // Suppress redundant arguments once a non-error result renders the canonical note card.
  const hasSuccessfulResult = () => !!props.tool.result && !props.tool.result.isError;
  const open = (id: string) => props.openNote(formatNoteUri(id), props.sessionId);

  if (props.method === 'list') {
    const query = () => {
      const args = record(props.value);
      return typeof args?.query === 'string' ? args.query.trim() : '';
    };
    return (
      <If when={query().length > 0}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            paddingHorizontal: 10,
            paddingVertical: 6,
            borderRadius: radius(8),
            backgroundColor: C.background,
            minWidth: 0,
          }}
        >
          <Icon name="search" size={13} color={C.muted} />
          <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
            {tr('Search query')}
          </Text>
          <Text
            style={[
              { ...codeTextStyle, color: C.text, flex: 1, minWidth: 0 },
              { userSelect: 'text' },
            ]}
          >
            {query()}
          </Text>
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

  const effectiveMethod = (): NotesToolMethod => {
    if (props.method !== 'write') return props.method;
    const action = record(props.value)?.action;
    if (action === 'patch') return 'patch';
    if (action === 'move') return 'moveNote';
    return 'write';
  };

  if (props.method === 'write') {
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
        when={effectiveMethod() === 'patch'}
        else={
          <If
            when={effectiveMethod() === 'moveNote'}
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
                  borderRadius: radius(8),
                  backgroundColor: C.background,
                  minWidth: 0,
                }}
              >
                <Text style={[{ ...codeTextStyle, color: C.secondary }, { userSelect: 'text' }]}>
                  {parsedMove()!.id}
                </Text>
                <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>
                  →
                </Text>
                <Text style={[{ ...codeTextStyle, color: C.text }, { userSelect: 'text' }]}>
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

  if (props.method === 'create') {
    const parsed = () => {
      const args = record(props.value);
      if (!args) return null;
      const title =
        typeof args.title === 'string' && args.title.trim()
          ? args.title.trim()
          : typeof args.id === 'string' && args.id.trim()
            ? args.id.trim()
            : '';
      const id = typeof args.id === 'string' && args.id.trim() ? args.id.trim() : undefined;
      const content = typeof args.content === 'string' ? args.content : '';
      return { title: title || tr('Create note'), id, content };
    };
    return (
      <If when={!hasSuccessfulResult()}>
        <If
          when={parsed() !== null}
          else={<LiteralFallback field="arguments" value={props.value} />}
        >
          <View style={{ gap: 8, minWidth: 0 }}>
            <NoteHeaderCard title={parsed()!.title} id={parsed()!.id} />
            <If when={parsed()!.content.length > 0}>
              <ContentPreview content={parsed()!.content} />
            </If>
          </View>
        </If>
      </If>
    );
  }

  if (props.method === 'edit') {
    const parsed = () => {
      const args = record(props.value);
      if (!args || typeof args.id !== 'string' || !args.id.trim()) return null;
      return {
        id: args.id.trim(),
        content: typeof args.content === 'string' ? args.content : '',
      };
    };
    return (
      <If when={!hasSuccessfulResult()}>
        <If
          when={parsed() !== null}
          else={<LiteralFallback field="arguments" value={props.value} />}
        >
          <View style={{ gap: 8, minWidth: 0 }}>
            <NoteHeaderCard title={parsed()!.id} onOpen={() => open(parsed()!.id)} />
            <ContentPreview content={parsed()!.content} />
          </View>
        </If>
      </If>
    );
  }

  if (props.method === 'patch') {
    const parsed = () => {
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
    return (
      <If when={parsed() !== null} else={<LiteralFallback field="arguments" value={props.value} />}>
        <View style={{ gap: 8, minWidth: 0 }}>
          <If when={!hasSuccessfulResult() || parsed()!.replaceAll}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, minWidth: 0 }}>
              <If when={!hasSuccessfulResult() && parsed()!.id.length > 0}>
                <View style={{ flex: 1, minWidth: 0 }}>
                  <NoteHeaderCard title={parsed()!.id} onOpen={() => open(parsed()!.id)} />
                </View>
              </If>
              <If when={parsed()!.replaceAll}>
                <Badge label={tr('Replace all')} tone="muted" />
              </If>
            </View>
          </If>
          <PatchDiffBlock
            oldString={parsed()!.oldString}
            newString={parsed()!.newString}
            userScroll={props.userScroll}
          />
        </View>
      </If>
    );
  }

  // moveNote
  const moveArgs = () => {
    const args = record(props.value);
    if (!args || typeof args.id !== 'string' || typeof args.targetId !== 'string') return null;
    return { id: args.id.trim(), targetId: args.targetId.trim() };
  };
  return (
    <If when={moveArgs() !== null} else={<LiteralFallback field="arguments" value={props.value} />}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          flexWrap: 'wrap',
          gap: 6,
          paddingHorizontal: 10,
          paddingVertical: 7,
          borderRadius: radius(8),
          backgroundColor: C.background,
          minWidth: 0,
        }}
      >
        <Text style={[{ ...codeTextStyle, color: C.secondary }, { userSelect: 'text' }]}>
          {moveArgs()!.id}
        </Text>
        <Text style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'none' }]}>→</Text>
        <Text style={[{ ...codeTextStyle, color: C.text }, { userSelect: 'text' }]}>
          {moveArgs()!.targetId}
        </Text>
      </View>
    </If>
  );
}

function NotesToolResult(props: NotesToolCardProps) {
  const envelope = () => unwrapEnvelope(props.value, !!props.tool.result?.isError);
  const open = (uri: string) => props.openNote(uri, props.sessionId);

  const renderCompleted = (payload: unknown) => {
    const obj = record(payload);

    if (props.method === 'list') {
      if (!Array.isArray(obj?.notes)) return <LiteralFallback field="result" value={props.value} />;
      const notes = obj.notes
        .map(parseNoteSummary)
        .filter((item): item is ParsedNoteSummary => item !== null);
      const folders = Array.isArray(obj.folders)
        ? obj.folders.filter((f): f is string => typeof f === 'string' && f.trim().length > 0)
        : [];
      return (
        <NoteListResult
          notes={notes}
          folders={folders}
          sessionId={props.sessionId}
          openNote={props.openNote}
        />
      );
    }

    if (props.method === 'read') {
      if (!obj || !('note' in obj)) return <LiteralFallback field="result" value={props.value} />;
      if (obj.note === null) return <WarningNotice text={tr('Note not found')} />;
      const doc = parseNoteDoc(obj.note);
      if (!doc) return <LiteralFallback field="result" value={props.value} />;
      const lines = countLines(doc.content);
      return (
        <View style={{ gap: 8, minWidth: 0 }}>
          <NoteHeaderCard
            title={doc.title}
            id={doc.id}
            uri={doc.uri}
            meta={lines > 0 ? tr('tool.code_lines_count', { count: lines }) : undefined}
            onOpen={() => open(doc.uri)}
          />
          <ContentPreview content={doc.content} />
        </View>
      );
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

    if (props.method === 'create') {
      const doc = parseNoteDoc(obj?.note);
      if (!doc) return <LiteralFallback field="result" value={props.value} />;
      const lines = countLines(doc.content);
      return (
        <View style={{ gap: 8, minWidth: 0 }}>
          <NoteHeaderCard
            title={doc.title}
            id={doc.id}
            uri={doc.uri}
            badge={tr('Note created')}
            badgeTone="success"
            meta={lines > 0 ? tr('tool.code_lines_count', { count: lines }) : undefined}
            onOpen={() => open(doc.uri)}
          />
          <If when={doc.content.length > 0}>
            <ContentPreview content={doc.content} />
          </If>
        </View>
      );
    }

    if (props.method === 'edit' || props.method === 'patch') {
      if (obj?.kind === 'updated') {
        const doc = parseNoteDoc(obj.note);
        if (!doc) return <LiteralFallback field="result" value={props.value} />;
        const lines = countLines(doc.content);
        return (
          <View style={{ gap: 8, minWidth: 0 }}>
            <NoteHeaderCard
              title={doc.title}
              id={doc.id}
              uri={doc.uri}
              badge={tr('Note updated')}
              badgeTone="success"
              meta={lines > 0 ? tr('tool.code_lines_count', { count: lines }) : undefined}
              onOpen={() => open(doc.uri)}
            />
            <If when={props.method === 'edit'}>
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

    // moveNote
    const doc = parseNoteDoc(obj?.note);
    if (!doc) return <LiteralFallback field="result" value={props.value} />;
    return (
      <NoteHeaderCard
        title={doc.title}
        id={doc.id}
        uri={doc.uri}
        badge={tr('Note moved')}
        badgeTone="success"
        onOpen={() => open(doc.uri)}
      />
    );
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
