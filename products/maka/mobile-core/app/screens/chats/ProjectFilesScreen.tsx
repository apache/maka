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
  computed,
  type JSX,
  type ViewRef,
  cleanup,
  effect,
  platform,
  reduceMotion,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
} from 'nsh';
import { ContextMenu, NavPage } from 'nsh/base';
import { SegmentedControl } from 'nsh-system-controls';
import { createTextCopy } from '../../copyText';
import { formatCount, tr } from '../../locale';
import {
  appendFileQuote,
  appendDraftQuotes,
  getDraft,
  quoteLimit,
  fetchGitWorkspaceDiff,
  parseUnifiedDiffFiles,
  type ParsedDiffFile,
} from '../../state/chat';
import { fileQuote } from '../../draftQuotes';
import { selectFiles } from '../../state/fileQuotes';
import { clipboardFilePath, formatFilePath } from '../../state/filePath';
import { showToast } from '../../state/hostPool';
import { hapticNotification, hapticSelection } from '../../state/preferences';
import { findScopedSession, listHostFiles, type ScopedSession } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  BannerNotice,
  EmptyState,
  GroupRow,
  Icon,
  InsetGroup,
  ScreenHeader,
} from '../../ui';
import { ListSkeleton } from '../../ui/Skeleton';
import { chatDrag } from './chatDrag';
import { fileStroke } from './fileStroke';

function statusBadgeProps(status: ParsedDiffFile['status']): {
  letter: string;
  color: string;
  bg: string;
} {
  switch (status) {
    case 'added':
      return { letter: 'A', color: token('success'), bg: token('success-tint') };
    case 'deleted':
      return { letter: 'D', color: token('destructive'), bg: token('destructive-tint') };
    case 'renamed':
      return { letter: 'R', color: token('primary'), bg: token('primary-tint') };
    default:
      return { letter: 'M', color: token('warning'), bg: token('warning-tint') };
  }
}

let nextDiffSource = 0;

export function ProjectFilesScreen(props: {
  item: ScopedSession;
  fileDragScope: () => string | undefined;
  active: () => boolean;
  onBack: () => void;
  onOpenDiff: (file: ParsedDiffFile, zoomSource: string | undefined) => void;
  onQuotedBackToChat: () => void;
}) {
  const rootId = props.item.rootId;
  const sessionId = props.item.session.id;
  const canQuote = props.item.session.kind !== 'room' && !props.item.session.archived;
  // Chats opened from a link need not be in the paged session list.
  const listed = !!findScopedSession(rootId, sessionId);
  const current = computed(() => {
    const latest = findScopedSession(rootId, sessionId)?.session;
    if (!latest) return !listed;
    return (
      !latest.archived &&
      latest.workspace.path === props.item.session.workspace.path &&
      latest.kind !== 'room' &&
      latest.boundaryRevision === props.item.session.boundaryRevision
    );
  });
  const draft = () => getDraft(rootId, sessionId);
  const copy = createTextCopy();

  const segment = signal(0); // 0 = Changes, 1 = Files
  const diffFiles = signal<ParsedDiffFile[]>([]);
  const diffTruncated = signal(false);
  const diffLoading = signal(true);
  const diffError = signal<string | null>(null);

  const currentDir = signal<string>('');
  const currentDirName = () => formatFilePath(Buffer.from(currentDir(), 'base64'));
  const dirStack = signal<string[]>([]);
  const dirEntries = signal<{ path: string; kind: string; displayPath: string }[]>([]);
  const dirLoading = signal(false);
  const dirError = signal<string | null>(null);

  const available = computed(
    () =>
      canQuote &&
      props.active() &&
      current() &&
      !!props.fileDragScope() &&
      !(segment() === 1 && dirError()),
  );
  const limitReached = () => draft().quotes.length >= quoteLimit;
  const hasFiles = computed(() =>
    segment() === 0
      ? diffFiles().some((file) => file.status !== 'deleted')
      : dirEntries().some((entry) => entry.kind !== 'directory'),
  );
  const selected = signal<string[] | null>(null);
  const editing = computed(() => selected() !== null);
  const checked = (path: string) => selected()?.includes(path) ?? false;
  const full = () => (selected()?.length ?? 0) + draft().quotes.length >= quoteLimit;
  const add = (paths: string[]) => {
    if (!available()) return;
    const prev = selected() ?? [];
    const next = selectFiles(prev, paths, draft().quotes, quoteLimit);
    if (next.length === prev.length) {
      if (paths.every(checked)) return;
      showToast(
        full() ? tr('Quote limit reached ({count})', { count: quoteLimit }) : tr('Already quoted'),
      );
      return;
    }
    selected.set(next);
    hapticSelection();
  };
  const stroke = fileStroke(
    () => available() && !full(),
    (paths) => {
      const starting = !editing();
      add(paths);
      if (starting && editing()) return () => selected.set(null);
    },
  );
  const cancel = () => {
    stroke.cancel();
    selected.set(null);
  };
  const toggle = (path: string) => {
    if (!checked(path)) return add([path]);
    selected.set(selected()!.filter((item) => item !== path));
    hapticSelection();
  };
  const quoteSelected = () => {
    const paths = selected();
    if (!available() || !paths?.length) return;
    const additions = paths.map((path) => fileQuote(path));
    if (!appendDraftQuotes(rootId, sessionId, additions)) return;
    cancel();
    hapticNotification('success');
    props.onQuotedBackToChat();
  };
  const rootPath = props.item.session.workspace?.path || '';
  const workspaceName = rootPath.split('/').filter(Boolean).pop();

  effect(() => {
    segment();
    currentDir();
    props.fileDragScope();
    available();
    cancel();
  });

  const loadDiff = async () => {
    diffLoading.set(true);
    diffError.set(null);
    try {
      const res = await fetchGitWorkspaceDiff(rootId, sessionId);
      if (res && typeof res.patch === 'string') {
        diffFiles.set(parseUnifiedDiffFiles(res.patch));
        diffTruncated.set(Boolean(res.truncated));
      } else {
        diffFiles.set([]);
        diffTruncated.set(false);
      }
    } catch (cause) {
      diffError.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      diffLoading.set(false);
    }
  };

  let directoryRequest = 0;
  cleanup(() => {
    directoryRequest += 1;
  });
  const loadDirectory = async (path: string) => {
    const request = ++directoryRequest;
    dirLoading.set(true);
    dirEntries.set([]);
    dirError.set(null);
    let after:
      | import('../../../../../../packages/plugin-sdk/src/generated/runtime').AgentFileCursor
      | null = null;
    try {
      do {
        const page: import('../../../../../../packages/plugin-sdk/src/generated/runtime').AgentFilePage =
          await listHostFiles(rootId, {
            sessionId,
            path: path ? { bytesBase64: path } : null,
            after,
          });
        if (request !== directoryRequest) return;
        dirEntries.update((previous) => [
          ...previous,
          ...page.entries.map(({ path, kind }) => ({
            path: path.bytesBase64,
            kind,
            displayPath: formatFilePath(Buffer.from(path.bytesBase64, 'base64')),
          })),
        ]);
        after = page.next;
      } while (after !== null);
    } catch (cause) {
      if (request === directoryRequest)
        dirError.set(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (request === directoryRequest) dirLoading.set(false);
    }
  };

  void loadDiff();

  const selectSegment = (index: number) => {
    if (segment() === index) return;
    if (index === 1) void loadDirectory(currentDir());
    segment.set(index);
  };

  const openDirectory = (path: string) => {
    void loadDirectory(path);
    currentDir.set(path);
  };

  const changesLabel = () =>
    diffFiles().length > 0 ? tr('Changes ({count})', { count: diffFiles().length }) : tr('Changes');

  const enterDir = (entry: ReturnType<typeof dirEntries>[number]) => {
    if (stroke.suppressPress() || !props.active()) return;
    if (editing()) {
      if (entry.kind !== 'directory') toggle(entry.displayPath);
      return;
    }
    if (entry.kind !== 'directory') {
      if (!available() || !appendFileQuote(rootId, sessionId, entry.displayPath, 1)) return;
      hapticNotification('success');
      showToast(tr('Quoted {path}', { path: entry.displayPath.split('/').at(-1)! }));
      props.onQuotedBackToChat();
      return;
    }
    hapticSelection();
    dirStack.update((s) => [...s, currentDir()]);
    openDirectory(entry.path);
  };

  const goUpDir = () => {
    const stack = dirStack();
    if (!stack.length) return;
    hapticSelection();
    const prev = stack[stack.length - 1];
    dirStack.set(stack.slice(0, -1));
    openDirectory(prev);
  };

  const copyItems = computed(() => [
    { id: 'path', label: tr('Copy path'), icon: 'doc.on.doc' },
    { id: 'name', label: tr('Copy name'), icon: 'doc.on.doc' },
  ]);
  const quotedKeys = computed(() => new Set(draft().quotes.map((q) => q.sourceKey)));
  function fileActions(path: string, selectable: boolean) {
    const actions = editing() ? [] : copyItems().map(({ id, label }) => ({ name: id, label }));
    if (selectable && checked(path)) {
      actions.push({ name: 'deselect', label: tr('Deselect file') });
    } else if (
      selectable &&
      available() &&
      !full() &&
      !quotedKeys().has(fileQuote(path).sourceKey)
    ) {
      actions.push({ name: 'select', label: tr('Select file') });
    }
    return actions;
  }
  function performFileAction(path: string, selectable: boolean, id: string) {
    if (!props.active() || !fileActions(path, selectable).some((action) => action.name === id))
      return;
    if (id === 'path') void copy(clipboardFilePath(path), tr('Copied'));
    else if (id === 'name') void copy(clipboardFilePath(path.split('/').at(-1)!), tr('Copied'));
    else toggle(path);
  }

  return (
    <NavPage
      style={{ flex: 1 }}
      title={workspaceName ?? tr('Workspace')}
      headerBackTitle={tr('Changes')}
      hidesBottomBarWhenPushed
      headerTransparent
      headerBackgroundOnScroll
      headerShadowVisible={false}
      header={
        <ScreenHeader
          title={workspaceName ?? tr('Workspace')}
          backLabel={tr('Chat')}
          onBack={props.onBack}
        />
      }
    >
      <ProjectContent />
    </NavPage>
  );

  function FileRow(row: {
    index: number;
    path: string;
    selectable: boolean;
    drag?: (view: ViewRef) => void;
    children?: JSX.Element;
  }) {
    const mounted = signal<ViewRef>();
    effect(() => {
      const view = mounted();
      const path = row.path;
      if (!view) return;
      const index = row.index;
      stroke.rows.set(index, { view, path: row.selectable && path ? path : undefined });
      cleanup(() => {
        if (stroke.rows.get(index)?.view === view) stroke.rows.delete(index);
      });
    });
    let shownPath: string | undefined;
    return (
      <View
        ref={(view) => {
          row.drag?.(view);
          mounted.set(view);
        }}
        onStartShouldSetResponderCapture={(event) => stroke.capture(row.index, event)}
        onResponderGrant={() => true}
        onResponderMove={stroke.move}
        onResponderStart={({ touches }) => {
          if (touches.length !== 2) stroke.cancel();
        }}
        onResponderEnd={stroke.finish}
        onResponderReject={stroke.cancel}
        onResponderTerminate={stroke.cancel}
        onResponderTerminationRequest={() => false}
      >
        <ContextMenu
          disabled={editing()}
          title={row.path}
          items={copyItems()}
          onOpen={() => {
            shownPath = row.path;
          }}
          onSelect={({ id }) => {
            if (editing() || shownPath !== row.path) return;
            performFileAction(row.path, row.selectable, id);
          }}
          trigger={row.children}
        />
      </View>
    );
  }

  function SelectButton() {
    return (
      <If when={canQuote && hasFiles()}>
        <ActionButton
          title={tr('Select files')}
          variant="quiet"
          icon="checkCircle"
          disabled={!available() || limitReached() || editing()}
          onPress={() => {
            if (available() && !editing() && !limitReached()) selected.set([]);
          }}
        />
      </If>
    );
  }

  function ProjectContent() {
    const insets = safeAreaInsets();
    const strokeInsets = computed(() => ({
      top: insets().top,
      bottom: editing() ? 0 : insets().bottom,
    }));
    effect(() => {
      strokeInsets();
      if (segment() === 1) dirEntries();
      stroke.layout();
    });
    cleanup(stroke.cancel);
    return (
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          ref={(view) => stroke.attach(view, strokeInsets)}
          onLayout={stroke.layout}
          onScroll={({ offset }) => stroke.scroll(offset.y)}
          onScrollDragStart={stroke.cancel}
          style={{ flex: 1 }}
          contentStyle={{
            flexGrow: 1,
            paddingTop: insets().top,
            paddingLeft: Math.max(0, insets().left - spacing.pageX),
            paddingRight: Math.max(0, insets().right - spacing.pageX),
            paddingBottom: Math.max(insets().bottom, 20) + 24,
          }}
        >
          {/* Segmented Control */}
          <View
            style={{
              paddingHorizontal: spacing.pageX,
              paddingTop: 12,
              paddingBottom: 12,
            }}
          >
            <If
              when={platform.os === 'ios'}
              else={
                <View
                  style={{
                    flexDirection: 'row',
                    backgroundColor: token('surface-muted'),
                    borderRadius: 10,
                    padding: 3,
                    gap: 4,
                  }}
                >
                  <View
                    role="button"
                    accessibilityLabel={changesLabel()}
                    onPress={() => selectSegment(0)}
                    style={{
                      flex: 1,
                      minHeight: spacing.rowMinHeight,
                      borderRadius: 8,
                      backgroundColor: segment() === 0 ? token('surface') : 'transparent',
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>
                      {changesLabel()}
                    </Text>
                  </View>
                  <View
                    role="button"
                    accessibilityLabel={tr('Files')}
                    onPress={() => selectSegment(1)}
                    style={{
                      flex: 1,
                      minHeight: spacing.rowMinHeight,
                      borderRadius: 8,
                      backgroundColor: segment() === 1 ? token('surface') : 'transparent',
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>
                      {tr('Files')}
                    </Text>
                  </View>
                </View>
              }
            >
              <SegmentedControl
                items={[{ title: changesLabel() }, { title: tr('Files') }]}
                selectedIndex={segment()}
                onChange={({ index }) => {
                  hapticSelection(segment(), index);
                  selectSegment(index);
                }}
                style={{ minHeight: spacing.rowMinHeight }}
              />
            </If>
          </View>

          {/* Tab 0: Git Changes */}
          <If when={segment() === 0}>
            <If when={diffError()}>
              <BannerNotice tone="destructive" title={diffError()!} />
            </If>
            <If when={diffTruncated()}>
              <BannerNotice tone="info" title={tr('Diff truncated for large workspace changes.')} />
            </If>

            <If
              when={diffFiles().length > 0}
              else={
                <If when={!diffError() && !diffTruncated()}>
                  <If when={!diffLoading()} else={<ListSkeleton />}>
                    <View style={{ flex: 1, justifyContent: 'center', paddingBottom: 40 }}>
                      <EmptyState icon="diff" tint="muted" title={tr('No uncommitted changes')} />
                    </View>
                  </If>
                </If>
              }
            >
              <InsetGroup header={tr('Modified files')} headerTrailing={<SelectButton />}>
                <Each of={diffFiles()} key={(f) => f.path}>
                  {(file, index) => {
                    const source = 'diff-row-' + nextDiffSource++;
                    const zoomSource = () =>
                      platform.os === 'ios' &&
                      Number.parseInt(platform.version, 10) >= 18 &&
                      !reduceMotion()
                        ? source
                        : undefined;
                    const selectable = () => file().status !== 'deleted';
                    const b = () => statusBadgeProps(file().status);
                    const fileName = () => file().path.split('/').pop() || file().path;
                    const dirPart = () => {
                      const parts = file().path.split('/');
                      return parts.length > 1 ? parts.slice(0, -1).join('/') : '';
                    };
                    return (
                      <FileRow index={index()} path={file().path} selectable={selectable()}>
                        <GroupRow
                          accessibilityActions={fileActions(file().path, selectable())}
                          onAccessibilityAction={({ actionName }) =>
                            performFileAction(file().path, selectable(), actionName)
                          }
                          sharedElement={zoomSource()}
                          first={index() === 0}
                          selected={checked(file().path)}
                          disabled={editing() && !selectable()}
                          leading={
                            <View
                              style={{
                                width: 24,
                                height: 24,
                                borderRadius: 6,
                                borderCurve: 'continuous',
                                backgroundColor: b().bg,
                                alignItems: 'center',
                                justifyContent: 'center',
                              }}
                            >
                              <Text
                                style={{
                                  ...type.caption,
                                  fontWeight: '700',
                                  color: b().color,
                                }}
                              >
                                {b().letter}
                              </Text>
                            </View>
                          }
                          title={fileName()}
                          subtitle={dirPart() || undefined}
                          trailing={
                            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                              <If when={checked(file().path)}>
                                <Icon name="checkCircle" color={token('primary')} size={20} />
                              </If>
                              <If when={file().added > 0}>
                                <Text
                                  style={{
                                    ...type.caption,
                                    fontWeight: '600',
                                    fontVariant: ['tabular-nums'],
                                    color: token('diff-add-fg'),
                                  }}
                                >
                                  {'+' + formatCount(file().added)}
                                </Text>
                              </If>
                              <If when={file().deleted > 0}>
                                <Text
                                  style={{
                                    ...type.caption,
                                    fontWeight: '600',
                                    fontVariant: ['tabular-nums'],
                                    color: token('diff-del-fg'),
                                  }}
                                >
                                  {'-' + formatCount(file().deleted)}
                                </Text>
                              </If>
                            </View>
                          }
                          chevron={!editing()}
                          divider={index() < diffFiles().length - 1}
                          accessibilityLabel={tr('Diff: {path}', { path: file().path })}
                          onPress={() => {
                            if (!props.active() || stroke.suppressPress()) return;
                            if (editing()) {
                              if (selectable()) toggle(file().path);
                              return;
                            }
                            hapticSelection();
                            props.onOpenDiff(file(), zoomSource());
                          }}
                        />
                      </FileRow>
                    );
                  }}
                </Each>
              </InsetGroup>
            </If>
          </If>

          {/* Tab 1: Workspace Files */}
          <If when={segment() === 1}>
            <If when={dirError()}>
              <BannerNotice tone="destructive" title={dirError()!} />
            </If>

            <If when={dirStack().length > 0}>
              <InsetGroup>
                <GroupRow
                  leading={<Icon name="chevronLeft" color={token('primary')} size={18} />}
                  title={tr('Parent directory')}
                  subtitle={currentDirName()}
                  tone="primary"
                  disabled={editing()}
                  onPress={goUpDir}
                />
              </InsetGroup>
            </If>

            <If
              when={dirEntries().length > 0}
              else={
                <If when={!dirError()}>
                  <If when={!dirLoading()} else={<ListSkeleton compact />}>
                    <View style={{ flex: 1, justifyContent: 'center', paddingBottom: 40 }}>
                      <EmptyState
                        icon="folder"
                        tint="muted"
                        title={tr('Folder is empty')}
                        subtitle={
                          currentDir()
                            ? currentDirName()
                            : rootPath || tr('No workspace path configured for this chat.')
                        }
                      />
                    </View>
                  </If>
                </If>
              }
            >
              <InsetGroup
                header={currentDir() ? currentDirName() : tr('Files')}
                headerTrailing={<SelectButton />}
                footer={
                  !canQuote || editing()
                    ? undefined
                    : limitReached()
                      ? tr('Quote limit reached ({count})', { count: quoteLimit })
                      : tr('Tap a file to quote it in chat.')
                }
              >
                <Each of={dirEntries()} key={(e) => e.path}>
                  {(entry, index) => {
                    const isFile = () => entry().kind !== 'directory';
                    const drag = chatDrag(() => {
                      const scope = props.fileDragScope();
                      if (scope && isFile() && available() && !editing())
                        return {
                          scope,
                          key: 'file:' + entry().path,
                          event: () => {
                            if (props.fileDragScope() === scope && available() && !editing())
                              props.onQuotedBackToChat();
                          },
                        };
                    });
                    return (
                      <FileRow
                        index={index()}
                        path={entry().displayPath}
                        selectable={isFile()}
                        drag={drag}
                      >
                        <GroupRow
                          leading={
                            <Icon
                              name={isFile() ? 'file' : 'folder'}
                              color={isFile() ? token('muted-foreground') : token('primary')}
                              size={18}
                            />
                          }
                          title={entry().displayPath.split('/').at(-1)!}
                          accessibilityActions={fileActions(entry().displayPath, isFile())}
                          onAccessibilityAction={({ actionName }) =>
                            performFileAction(entry().displayPath, isFile(), actionName)
                          }
                          selected={checked(entry().displayPath)}
                          trailing={
                            <If when={checked(entry().displayPath)}>
                              <Icon name="checkCircle" color={token('primary')} size={20} />
                            </If>
                          }
                          chevron={!isFile()}
                          divider={index() < dirEntries().length - 1}
                          onPress={isFile() && !canQuote ? undefined : () => enterDir(entry())}
                          disabled={
                            editing()
                              ? !isFile()
                              : isFile() && canQuote && (!available() || limitReached())
                          }
                        />
                      </FileRow>
                    );
                  }}
                </Each>
              </InsetGroup>
            </If>
          </If>
        </Scroll>
        <If when={canQuote && !current()}>
          <BannerNotice tone="info" title={tr('Source unavailable')} />
        </If>
        <If when={editing()}>
          <View
            style={{
              paddingTop: 8,
              paddingLeft: Math.max(spacing.pageX, insets().left),
              paddingRight: Math.max(spacing.pageX, insets().right),
              paddingBottom: insets().bottom,
              gap: 8,
            }}
          >
            <If when={full()}>
              <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                {tr('Quote limit reached ({count})', { count: quoteLimit })}
              </Text>
            </If>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <ActionButton title={tr('Cancel')} variant="quiet" onPress={cancel} />
              <Text
                style={{
                  flex: 1,
                  textAlign: 'center',
                  ...type.footnote,
                  color: token('foreground'),
                }}
              >
                {tr('{count} selected', { count: selected()?.length ?? 0 })}
              </Text>
              <ActionButton
                title={tr('Quote')}
                disabled={!available() || !selected()?.length}
                onPress={quoteSelected}
              />
            </View>
          </View>
        </If>
      </View>
    );
  }
}
