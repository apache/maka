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
  effect,
  inputAction,
  keymap,
  List,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type InputRef,
} from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { Icon } from './Icon';
import { tr } from './locale';
import { hasOpenModalSurface } from './ModalDialog';
import {
  type CodeLocation,
  formatReviewNote,
  reviewBatchPayload,
  reviewNoteToQuote,
  reviewNotesToQuotes,
  type ReviewPromptPayload,
  type GitHubReviewThread,
  type PendingPrComment,
  type ReviewNote,
  type ReviewStore,
  type SymbolLocationBatch,
} from './reviewState';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  layeredColor,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveSelectedRowStyle,
  resolveSheetStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const bodyStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : 20,
});
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const codeStyleOf = (t: ResolvedTheme) => ({
  fontFamily: 'monospace' as const,
  fontSize: FONT_SIZES.small,
  lineHeight: t.terminal ? 16 : 20,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};

export function lineRangeText(startLine: number, endLine: number): string {
  return realLineRangeText(startLine + 1, endLine + 1);
}

export function realLineRangeText(startLine1: number, endLine1: number): string {
  return startLine1 === endLine1
    ? tr('Line {line}', { line: String(startLine1) })
    : tr('Lines {start}–{end}', { start: String(startLine1), end: String(endLine1) });
}

function formatShortTimestamp(iso: string): string {
  if (!iso) return '';
  const idx = iso.indexOf('T');
  return idx > 0 ? iso.slice(0, idx) : iso;
}

export function AddLineNoteButton(props: { onPress(): void }) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      accessibilityLabel={tr('Add review note')}
      tooltip={renderTip(() => tr('Add review note'))}
      onPress={props.onPress}
      style={{
        width: 20,
        height: 20,
        minHeight: 20,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: resolveThemeNominalRadius(theme(), 4),
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: theme().colors.action,
      }}
      emphasis="primary"
    >
      <Icon name="plus" size={12} color={theme().colors.onAction} />
    </Button>
  );
}

export function InlineReviewComposer(props: {
  startLine: number;
  endLine: number;
  realStartLine?: number;
  realEndLine?: number;
  initialComment?: string;
  canPrompt: boolean;
  prCommentMode?: boolean;
  prHunkNotice?: string;
  onAddPrComment?(comment: string): void;
  onSave(comment: string): void;
  onInsertPrompt(comment: string): void;
  onSendNow(comment: string): void;
  onCancel(): void;
}) {
  const theme = () => useResolvedTheme();
  const draft = signal(props.initialComment ?? '');
  const valid = () => draft().trim().length > 0;
  let focusedOnce = false;
  const focused = signal(false);
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    cleanup(keymap.bind('escape', () => props.onCancel(), { when: 'always' }));
    cleanup(keymap.bind('mod+enter', submitDefault, { when: 'always' }));
  });

  const displayRange = () =>
    props.realStartLine !== undefined
      ? realLineRangeText(props.realStartLine, props.realEndLine ?? props.realStartLine)
      : lineRangeText(props.startLine, props.endLine);

  const submitDefault = () => {
    if (!valid()) return;
    if (props.onAddPrComment) props.onAddPrComment(draft());
    else if (props.canPrompt) props.onSendNow(draft());
    else props.onSave(draft());
  };

  return (
    <View
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      style={{
        marginVertical: 4,
        marginHorizontal: 8,
        padding: 8,
        gap: 8,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Icon name="conversation" size={14} color={theme().colors.accentText} />
        <Text
          style={{
            ...captionStyleOf(theme()),
            flex: 1,
            color: theme().colors.secondary,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {displayRange()}
        </Text>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Cancel')}
          onPress={props.onCancel}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            width: 24,
            minHeight: 24,
            paddingHorizontal: 4,
            alignItems: 'center',
          }}
        >
          <Icon name="close" size={14} color={theme().colors.muted} />
        </Button>
      </View>
      <Input
        ref={(node: InputRef | null) => {
          if (node && !focusedOnce) {
            focusedOnce = true;
            focused.set(true);
            node.focus();
            cleanup(() => focused.set(false));
          }
        }}
        multiline
        value={draft()}
        onChange={({ value }) => draft.set(value)}
        onSubmit={submitDefault}
        submitBehavior="newline"
        placeholder={
          props.onAddPrComment
            ? tr('Add a GitHub PR comment or local agent note…')
            : tr('Add a review note or prompt…')
        }
        accessibilityLabel={tr('Add review note')}
        style={{
          ...bodyStyleOf(theme()),
          minHeight: 56,
          maxHeight: 140,
          paddingHorizontal: 8,
          paddingVertical: 6,
          borderRadius: resolveThemeNominalRadius(theme(), 6),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().surfaces.group.background,
          color: theme().colors.text,
        }}
      />
      <If when={props.prHunkNotice !== undefined}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontSize: FONT_SIZES.caption,
            color: theme().colors.muted,
          }}
        >
          {props.prHunkNotice}
        </Text>
      </If>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-end',
          gap: 4,
          flexWrap: 'wrap',
        }}
      >
        <If when={!props.prCommentMode}>
          <Button
            accessibilityLabel={tr('Save note')}
            disabled={!valid()}
            onPress={() => {
              if (valid()) props.onSave(draft());
            }}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              height: 28,
              paddingHorizontal: 8,
              backgroundColor: theme().surfaces.group.background,
            }}
            emphasis="default"
            fill={theme().surfaces.group.background}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
              {tr('Save note')}
            </Text>
          </Button>
          <If when={props.canPrompt}>
            <Button
              accessibilityLabel={tr('Add to prompt')}
              disabled={!valid()}
              onPress={() => {
                if (valid()) props.onInsertPrompt(draft());
              }}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 8,
                backgroundColor: theme().surfaces.group.background,
              }}
              emphasis="default"
              fill={theme().surfaces.group.background}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
                {tr('Add to prompt')}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Send now')}
              disabled={!valid()}
              onPress={() => {
                if (valid()) props.onSendNow(draft());
              }}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 10,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                backgroundColor: props.onAddPrComment
                  ? theme().colors.raised
                  : theme().colors.action,
              }}
              emphasis={props.onAddPrComment ? 'default' : 'primary'}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Icon
                name="send"
                size={12}
                color={props.onAddPrComment ? theme().colors.text : theme().colors.onAction}
              />
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: props.onAddPrComment ? theme().colors.text : theme().colors.onAction,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {tr('Send now')}
              </Text>
            </Button>
          </If>
        </If>
        <If when={Boolean(props.onAddPrComment)}>
          <Button
            accessibilityLabel={tr('Add PR comment')}
            disabled={!valid()}
            onPress={() => {
              if (valid() && props.onAddPrComment) props.onAddPrComment(draft());
            }}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              height: 28,
              paddingHorizontal: 10,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              backgroundColor: theme().colors.action,
            }}
            emphasis="primary"
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Icon name="plus" size={12} color={theme().colors.onAction} />
            <Text
              style={{
                ...captionStyleOf(theme()),
                color: theme().colors.onAction,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {props.prCommentMode ? tr('Save PR comment') : tr('Add PR comment')}
            </Text>
          </Button>
        </If>
      </View>
    </View>
  );
}

export function InlineReviewNoteCard(props: {
  note: ReviewNote;
  canPrompt: boolean;
  onEdit(): void;
  onRemove(): void;
  onSendNow(): void;
}) {
  const theme = () => useResolvedTheme();
  const rangeLabel = () =>
    props.note.realStartLine !== undefined
      ? realLineRangeText(
          props.note.realStartLine,
          props.note.realEndLine ?? props.note.realStartLine,
        )
      : lineRangeText(props.note.startLine, props.note.endLine);

  return (
    <View
      style={{
        marginVertical: 4,
        marginHorizontal: 8,
        padding: 8,
        gap: 4,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Icon name="note" size={14} color={theme().colors.accentText} />
        <Text
          style={{
            ...captionStyleOf(theme()),
            flex: 1,
            color: theme().colors.secondary,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {rangeLabel()}
        </Text>
        <If when={props.canPrompt}>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Send now')}
            tooltip={renderTip(() => tr('Send now'))}
            onPress={props.onSendNow}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 24,
              height: 24,
              paddingHorizontal: 6,
              paddingVertical: 0,
              alignItems: 'center',
            }}
          >
            <Icon name="send" size={12} color={theme().colors.accentText} />
          </Button>
        </If>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Edit note')}
          tooltip={renderTip(() => tr('Edit note'))}
          onPress={props.onEdit}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 24,
            height: 24,
            paddingHorizontal: 6,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="edit" size={12} color={theme().colors.secondary} />
        </Button>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Remove note')}
          tooltip={renderTip(() => tr('Remove note'))}
          onPress={props.onRemove}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 24,
            height: 24,
            paddingHorizontal: 6,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="trash" size={12} color={theme().colors.muted} />
        </Button>
      </View>
      <Text
        style={[{ ...bodyStyleOf(theme()), color: theme().colors.text }, { userSelect: 'text' }]}
      >
        {props.note.comment}
      </Text>
    </View>
  );
}

export function PendingPrCommentCard(props: {
  draft: PendingPrComment;
  onEdit(): void;
  onRemove(): void;
}) {
  const theme = () => useResolvedTheme();
  const rangeLabel = () =>
    realLineRangeText(props.draft.startLine ?? props.draft.line, props.draft.line);

  return (
    <View
      style={{
        marginVertical: 4,
        marginHorizontal: 8,
        padding: 8,
        gap: 4,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.accent,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Icon name="conversation" size={14} color={theme().colors.accentText} />
        <Text
          style={{
            ...captionStyleOf(theme()),
            color: theme().colors.accentText,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {tr('Pending PR comment')}
        </Text>
        <Text style={{ ...captionStyleOf(theme()), flex: 1, color: theme().colors.muted }}>
          {rangeLabel()}
        </Text>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Edit note')}
          tooltip={renderTip(() => tr('Edit note'))}
          onPress={props.onEdit}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 24,
            height: 24,
            paddingHorizontal: 6,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="edit" size={12} color={theme().colors.secondary} />
        </Button>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Remove note')}
          tooltip={renderTip(() => tr('Remove note'))}
          onPress={props.onRemove}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 24,
            height: 24,
            paddingHorizontal: 6,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="trash" size={12} color={theme().colors.muted} />
        </Button>
      </View>
      <Text
        style={[{ ...bodyStyleOf(theme()), color: theme().colors.text }, { userSelect: 'text' }]}
      >
        {props.draft.body}
      </Text>
    </View>
  );
}

export function GitHubThreadCard(props: {
  thread: GitHubReviewThread;
  canPrompt: boolean;
  onReply(body: string): Promise<string | null>;
  onAskAgent(mode: 'insert' | 'send'): void;
}) {
  const theme = () => useResolvedTheme();
  const replying = signal(false);
  const replyText = signal('');
  const submitting = signal(false);
  const error = signal('');

  const submitReply = async () => {
    const trimmed = replyText().trim();
    if (!trimmed || submitting()) return;
    submitting.set(true);
    error.set('');
    try {
      const errMsg = await props.onReply(trimmed);
      if (errMsg) {
        error.set(errMsg);
      } else {
        replyText.set('');
        replying.set(false);
      }
    } finally {
      submitting.set(false);
    }
  };

  return (
    <View
      style={{
        marginVertical: 4,
        marginHorizontal: 8,
        padding: 8,
        gap: 8,
        borderRadius: resolveThemeNominalRadius(theme(), 8),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        backgroundColor: theme().surfaces.panel.background,
      }}
    >
      <Each of={props.thread.comments} key={(c) => String(c.id)}>
        {(comment, index) => (
          <View
            style={{
              gap: 4,
              ...(index() > 0
                ? { paddingTop: 6, borderTopWidth: 1, borderTopColor: theme().colors.lineSoft }
                : {}),
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Icon name="user" size={12} color={theme().colors.secondary} />
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: theme().colors.text,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                @{comment().author}
              </Text>
              <If when={comment().createdAt.length > 0}>
                <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                  {formatShortTimestamp(comment().createdAt)}
                </Text>
              </If>
              <If when={index() === 0 && props.thread.outdated}>
                <View
                  style={{
                    paddingHorizontal: 6,
                    paddingVertical: 2,
                    borderRadius: resolveThemeNominalRadius(theme(), 4),
                    backgroundColor: theme().surfaces.group.background,
                  }}
                >
                  <Text
                    style={{
                      fontSize: FONT_SIZES.caption,
                      lineHeight: 16,
                      color: theme().colors.muted,
                    }}
                  >
                    {tr('Outdated')}
                  </Text>
                </View>
              </If>
            </View>
            <Text
              style={[
                { ...bodyStyleOf(theme()), color: theme().colors.text },
                { userSelect: 'text' },
              ]}
            >
              {comment().body}
            </Text>
          </View>
        )}
      </Each>

      <If
        when={replying()}
        else={
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              flexWrap: 'wrap',
            }}
          >
            <Button
              accessibilityLabel={tr('Reply')}
              onPress={() => replying.set(true)}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 24,
                height: 24,
                paddingHorizontal: 8,
                paddingVertical: 0,
                backgroundColor: theme().surfaces.group.background,
              }}
              emphasis="default"
              fill={theme().surfaces.group.background}
            >
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
                {tr('Reply')}
              </Text>
            </Button>
            <If when={props.canPrompt}>
              <Button
                accessibilityLabel={tr('Add to prompt')}
                onPress={() => props.onAskAgent('insert')}
                style={{
                  ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  backgroundColor: theme().surfaces.group.background,
                }}
                emphasis="default"
                fill={theme().surfaces.group.background}
              >
                <Icon name="snippet" size={12} color={theme().colors.secondary} />
                <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
                  {tr('Ask Agent')}
                </Text>
              </Button>
            </If>
          </View>
        }
      >
        <View style={{ gap: 6, paddingTop: 4 }}>
          <Input
            multiline
            value={replyText()}
            onChange={({ value }) => replyText.set(value)}
            submitBehavior="newline"
            placeholder={tr('Write a reply on GitHub…')}
            accessibilityLabel={tr('Reply')}
            style={{
              ...bodyStyleOf(theme()),
              minHeight: 48,
              maxHeight: 120,
              paddingHorizontal: 8,
              paddingVertical: 6,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
              backgroundColor: theme().surfaces.group.background,
              color: theme().colors.text,
            }}
          />
          <If when={error().length > 0}>
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.danger }}>
              {error()}
            </Text>
          </If>
          <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 4 }}>
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Cancel')}
              disabled={submitting()}
              onPress={() => {
                replying.set(false);
                error.set('');
              }}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 8,
              }}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                {tr('Cancel')}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Reply')}
              disabled={!replyText().trim() || submitting()}
              onPress={() => void submitReply()}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 10,
                backgroundColor: theme().colors.action,
              }}
              emphasis="primary"
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: theme().colors.onAction,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {submitting() ? tr('Sending…') : tr('Reply')}
              </Text>
            </Button>
          </View>
        </View>
      </If>
    </View>
  );
}

export function ReviewBatchBar(props: {
  sessionId: string;
  store: ReviewStore;
  canPrompt: boolean;
  onJumpToNote(note: ReviewNote): void;
  onDeliver(payload: ReviewPromptPayload, mode: 'insert' | 'send'): boolean;
}) {
  const theme = () => useResolvedTheme();
  const expanded = signal(false);
  const notes = () => props.store.notes(props.sessionId);

  const deliverAll = (mode: 'insert' | 'send') => {
    const list = notes();
    if (list.length === 0) return;
    if (props.onDeliver(reviewBatchPayload(list), mode)) {
      props.store.clearNotes(props.sessionId);
      expanded.set(false);
    }
  };

  return (
    <If when={notes().length > 0}>
      <View
        style={{
          ...resolveSheetStyle(theme(), { radius: 8 }),
          padding: 8,
          gap: 8,
          flexShrink: 0,
        }}
      >
        <If when={expanded()}>
          <Scroll style={{ maxHeight: 160 }}>
            <View style={{ gap: 4 }}>
              <Each of={notes()} key={(note) => note.id}>
                {(note) => (
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      paddingHorizontal: 6,
                      paddingVertical: 4,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      backgroundColor: theme().surfaces.panel.background,
                    }}
                  >
                    <Button
                      emphasis="quiet"
                      onPress={inputAction(props.onJumpToNote, note())}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        flexDirection: 'column',
                        alignItems: 'flex-start',
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                      }}
                    >
                      <Text
                        style={[
                          {
                            ...captionStyleOf(theme()),
                            color: theme().colors.secondary,
                            fontWeight: FONT_WEIGHTS.medium,
                          },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {note().pathLabel} ·{' '}
                        {note().realStartLine !== undefined
                          ? realLineRangeText(
                              note().realStartLine!,
                              note().realEndLine ?? note().realStartLine!,
                            )
                          : lineRangeText(note().startLine, note().endLine)}
                      </Text>
                      <Text
                        style={[
                          { ...captionStyleOf(theme()), color: theme().colors.text },
                          { numberOfLines: 1 },
                        ]}
                      >
                        {note().comment}
                      </Text>
                    </Button>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={tr('Remove note')}
                      onPress={() => props.store.removeNote(props.sessionId, note().id)}
                      style={{
                        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                        width: 24,
                        minHeight: 24,
                        paddingHorizontal: 4,
                        alignItems: 'center',
                      }}
                    >
                      <Icon name="close" size={12} color={theme().colors.muted} />
                    </Button>
                  </View>
                )}
              </Each>
            </View>
          </Scroll>
        </If>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            flexWrap: 'wrap',
          }}
        >
          <Button
            emphasis="quiet"
            onPress={() => expanded.set(!expanded())}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              height: 28,
              paddingHorizontal: 8,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
            hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
          >
            <Icon name={expanded() ? 'down' : 'up'} size={14} color={theme().colors.secondary} />
            <Text
              style={{
                ...captionStyleOf(theme()),
                color: theme().colors.text,
                fontWeight: FONT_WEIGHTS.medium,
              }}
            >
              {tr('review.notes_count', { count: notes().length })}
            </Text>
          </Button>
          <View style={{ flex: 1 }} />
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Clear notes')}
            onPress={() => {
              props.store.clearNotes(props.sessionId);
              expanded.set(false);
            }}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              height: 28,
              paddingHorizontal: 8,
            }}
          >
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
              {tr('Clear notes')}
            </Text>
          </Button>
          <If when={props.canPrompt}>
            <Button
              accessibilityLabel={tr('Add to prompt')}
              onPress={() => deliverAll('insert')}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 8,
                backgroundColor: theme().colors.raised,
              }}
              emphasis="default"
            >
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
                {tr('Add to prompt')}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Send review')}
              onPress={() => deliverAll('send')}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                height: 28,
                paddingHorizontal: 10,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 4,
                backgroundColor: theme().colors.action,
              }}
              emphasis="primary"
            >
              <Icon name="send" size={12} color={theme().colors.onAction} />
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: theme().colors.onAction,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {tr('Send review')}
              </Text>
            </Button>
          </If>
        </View>
      </View>
    </If>
  );
}

export function SymbolLocationsDrawer(props: {
  batch: SymbolLocationBatch;
  pathLabel(loc: CodeLocation): string;
  onSelect(loc: CodeLocation, index: number): void;
  onClose(): void;
}) {
  const theme = () => useResolvedTheme();
  const title = () =>
    props.batch.kind === 'definitions'
      ? tr('Definitions · {symbol} ({count})', {
          symbol: props.batch.symbol,
          count: props.batch.locations.length,
        })
      : tr('References · {symbol} ({count})', {
          symbol: props.batch.symbol,
          count: props.batch.locations.length,
        });
  const backendLabel = () =>
    props.batch.backend.kind === 'lsp' ? props.batch.backend.server : tr('Indexed fallback');

  return (
    <View
      style={{
        height: theme().terminal ? 10 : 196,
        minHeight: theme().terminal ? 6 : 120,
        ...resolveSheetStyle(theme(), { radius: 8 }),
        padding: 8,
        gap: 6,
        flexShrink: 0,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Icon name="symbol" size={14} color={theme().colors.accentText} />
        <Text
          style={[
            {
              ...captionStyleOf(theme()),
              flex: 1,
              color: theme().colors.text,
              fontWeight: FONT_WEIGHTS.medium,
            },
            { numberOfLines: 1 },
          ]}
        >
          {title()}
        </Text>
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
          {backendLabel()}
        </Text>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Close symbol results')}
          tooltip={renderTip(() => tr('Close symbol results'))}
          onPress={props.onClose}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            width: 24,
            minHeight: 24,
            height: 24,
            paddingHorizontal: 4,
            paddingVertical: 0,
            alignItems: 'center',
          }}
        >
          <Icon name="close" size={14} color={theme().colors.muted} />
        </Button>
      </View>
      <If when={props.batch.truncated}>
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
          {tr('Showing first {count} matches', {
            count: props.batch.locations.length,
          })}
        </Text>
      </If>
      <List
        each={props.batch.locations}
        keyExtractor={(loc: CodeLocation, index: number) =>
          `${loc.path.bytesBase64}:${loc.range.start.line}:${loc.range.start.column}:${index}`
        }
        estimatedItemSize={36}
        style={{ flex: 1, minHeight: 0 }}
      >
        {(loc, index) => (
          <Button
            emphasis="quiet"
            selected={props.batch.activeIndex === index()}
            onPress={() => props.onSelect(loc(), index())}
            style={{
              flexDirection: 'column',
              alignItems: 'stretch',
              paddingHorizontal: 8,
              paddingVertical: 4,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              gap: 2,
              ...(props.batch.activeIndex === index()
                ? resolveSelectedRowStyle(theme())
                : { backgroundColor: 'transparent' }),
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
              <Text
                style={[
                  {
                    ...captionStyleOf(theme()),
                    color: theme().colors.secondary,
                    fontWeight: FONT_WEIGHTS.medium,
                    flexShrink: 1,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {props.pathLabel(loc())}:{loc().range.start.line + 1}
              </Text>
            </View>
            <If when={loc().preview.length > 0}>
              <Text
                style={[
                  {
                    ...codeStyleOf(theme()),
                    fontSize: FONT_SIZES.small,
                    color: theme().colors.muted,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {loc().preview}
              </Text>
            </If>
          </Button>
        )}
      </List>
    </View>
  );
}

export { formatReviewNote, reviewNoteToQuote, reviewNotesToQuotes };
