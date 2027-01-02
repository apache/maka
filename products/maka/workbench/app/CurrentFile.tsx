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

import { createHash } from 'crypto';
import {
  batch,
  type Bounds,
  untracked,
  Clipboard,
  cleanup,
  computed,
  effect,
  Image,
  type InputRef,
  inputAction,
  keymap,
  platform,
  resource,
  Scroll,
  signal,
  Text,
  View,
  type ViewRef,
} from 'nsh';
import {
  ContextMenu,
  Editor,
  type EditorDecoration,
  type EditorPosition,
  type EditorRange,
  type EditorRef,
  type EditorSearchResult,
  type EditorSelection,
  MenuItem,
  Popover,
  TextView,
} from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import { host as nativeHost, MarkdownFileEditor } from 'maka/host';
import { handleTextViewLinkContextMenuSelect, textViewLinkContextMenu } from './LinkContextMenu';
import { settingsValue } from './settingsOperations';
import type {
  AgentFileChange,
  QuoteRef,
  WorkspacePath,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { FileView, Host, Output } from './host';
import { chatMarkdownStyles } from './MarkdownBody';
import { MermaidView } from './MermaidView';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { NativeFileTree } from './NativeFileTree';
import {
  MAX_DIRECTORY_PREVIEW_DEPTH,
  buildChildFileTarget,
  buildDirectoryPreviewTree,
  createDirectoryRecoveryState,
  previewPathKey,
  type DirectorySnapshot,
  type PreviewDirectoryEntry,
  type PreviewFileReadPath,
} from './directoryPreviewCore';
import { readPreviewDirectory, type PreviewDirectoryReader } from './workspaceDirectory';
import { Icon } from './Icon';
import { hasOpenModalSurface } from './ModalDialog';
import { PreviewImageCanvas, ImageViewerButton, type OpenImageViewer } from './ImageViewer';
import { diskFileActions, isMacOsAppBundlePath, type FileActions } from './fileActions';
import { revealLabel, runFileAction } from './FileActionMenu';
import { toast } from './toastStore';
import { tr } from './locale';
import { readingPlace } from './readingPlace';
import { formatCount } from './numberFormat';
import { reviewNoteToQuote, InlineReviewComposer, InlineReviewNoteCard } from './ReviewComposer';
import {
  basenameLabel,
  parentPathOf,
  type CodeDefinitionResult as AgentCodeDefinitionResult,
  type CodeHoverResult as AgentCodeHoverResult,
  type ReviewNote,
  type ReviewPromptPayload,
  type ReviewStore,
} from './reviewState';
import {
  createText,
  errorMessage,
  errorText,
  isObservationCancelled,
  message,
  renderText,
  UiError,
  type UiText,
} from './text';
import {
  AnimatedOverlay,
  Button,
  FONT_SIZES,
  SegmentedControl,
  Tooltip,
  dropdownMotionConfig,
  resolveButtonRecipe,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveMenuRowStyle,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
  type ResolvedTheme,
} from '@maka-agent/ui';

function resolveCodeTextStyle(theme: ResolvedTheme) {
  return {
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}
import { CsvTableView } from './viewers/CsvTableView';
import {
  DocxDocumentView,
  isDocxFileName,
  type DocxErrorView,
  type DocxFileView,
} from './viewers/DocxDocumentView';
import { isCsvFileName } from './viewers/csvParser';
import {
  buildStageFileQuote,
  extractEditorSelection,
  selectionQuoteSource,
} from './stageFileQuote';
import { isMediaFileName, MediaViewer, workspaceMediaRequest } from './viewers/MediaViewer';
import { PdfViewer, type PdfFileView } from './viewers/PdfViewer';
import {
  isPdfFileName,
  PDF_INITIAL_PROBE_BYTES,
  type PdfRangeReader,
} from './viewers/pdfTransport';
import {
  formatSpreadsheetBytes,
  isSpreadsheetFileName,
  SPREADSHEET_PAGE_ROWS,
} from './viewers/spreadsheet';
import {
  type SpreadsheetPageRequest,
  type SpreadsheetPreviewOutput,
  type SpreadsheetPreviewReady,
  SpreadsheetView,
} from './viewers/SpreadsheetView';
import {
  createSelectionQuestion,
  SelectionQuestionGuard,
  type SelectionDelivery,
  type SelectionAsk,
} from './viewers/SelectionAsk';
import type { TableAskController } from './viewers/TableAsk';
import {
  isAttachmentFilePath,
  isExternalFilePath,
  isWorkspacePath,
  type WorkspaceFileAnchor,
  type WorkspaceFileTarget,
} from './workspaceFileState';

const AUTO_PREVIEW_BYTES = 2 * 1024 * 1024;

type TextFile = Extract<FileView, { kind: 'text' }>;
type SpreadsheetReadyFile = { kind: 'spreadsheet'; preview: SpreadsheetPreviewReady };
type SpreadsheetTooLargeFile = { kind: 'spreadsheet_too_large'; bytes: number; maxBytes: number };
type SpreadsheetInvalidFile = {
  kind: 'spreadsheet_invalid';
  reason: Extract<SpreadsheetPreviewOutput, { kind: 'invalid' }>['reason'];
  bytes: number;
};
type CurrentFileView =
  | FileView
  | DocxFileView
  | DocxErrorView
  | SpreadsheetReadyFile
  | SpreadsheetTooLargeFile
  | SpreadsheetInvalidFile;
type FileBuffer = { view: TextFile; version: string; original: string; text: string };
type FileState =
  | CurrentFileView
  | { kind: 'idle' }
  | { kind: 'loading'; previous: CurrentFileView | null }
  | { kind: 'error'; message: UiText; previous: CurrentFileView | null };

export type CurrentFileModel = FileActions & {
  target: WorkspaceFileTarget;
  readOnly: boolean;
  externalPath?: string;
  selectionQuestion?: ReturnType<typeof createSelectionQuestion>;
  anchor(): WorkspaceFileAnchor | undefined;
  setAnchor(anchor?: WorkspaceFileAnchor): void;
  state(): FileState;
  buffer(): FileBuffer | null;
  dirty(): boolean;
  saving(): boolean;
  saveError(): string;
  revision(): number;
  edit(text: string): void;
  save(): Promise<boolean>;
  discard(): void;
  stale(): boolean;
  activate(): void;
  suspend(): void;
  loadSpreadsheetPage?: (request: SpreadsheetPageRequest) => Promise<SpreadsheetPreviewOutput>;
  verifySelection(version: string): Promise<boolean>;
  readRange?: PdfRangeReader;
  pdfViewerUrl?: () => Promise<string>;
  pdfViewerOrigin?: () => Promise<string>;
  browseDirectory?: (path: PreviewFileReadPath) => PreviewDirectoryReader;
  directorySupported?: () => boolean | null;
  pathLabel?: (path: WorkspacePath) => string;
  refresh(): void;
  dispose(): void;
};

export type FileCodeNavigation = {
  store: ReviewStore;
  canPrompt: boolean;
  deliverPrompt(payload: ReviewPromptPayload, mode: 'insert' | 'send'): boolean;
  checkDefinition(position: EditorPosition): Promise<AgentCodeDefinitionResult | null>;
  goToDefinition(position: EditorPosition): Promise<void>;
  findReferences(position: EditorPosition): Promise<void>;
  hover(position: EditorPosition): Promise<AgentCodeHoverResult | null>;
};

type FileSubscription = {
  readFile(): Promise<FileView>;
  close(): Promise<void>;
};
type WatchSubscription = {
  next(): Promise<AgentFileChange | null>;
  close(): Promise<void>;
};
type Watching = {
  stream: WatchSubscription | null;
  ready: boolean;
  changes: number;
  checking?: boolean;
};
type Reading = { stream: FileSubscription | null };

const captured = (state: FileState): CurrentFileView | null =>
  state.kind === 'idle'
    ? null
    : state.kind === 'loading' || state.kind === 'error'
      ? state.previous
      : state;

function mapSpreadsheetPreview(result: SpreadsheetPreviewOutput): CurrentFileView {
  switch (result.kind) {
    case 'ready':
      return { kind: 'spreadsheet', preview: result };
    case 'absent':
      return { kind: 'absent' };
    case 'unsupported':
      return { kind: 'unsupported', fileKind: result.fileKind };
    case 'version_mismatch':
      return { kind: 'changed' };
    case 'too_large':
      return { kind: 'spreadsheet_too_large', bytes: result.bytes, maxBytes: result.maxBytes };
    case 'invalid':
      return { kind: 'spreadsheet_invalid', reason: result.reason, bytes: result.bytes };
  }
}

const close = async (resource: { stream: { close(): Promise<void> } | null } | null) => {
  const stream = resource?.stream;
  if (resource) resource.stream = null;
  if (stream) await stream.close();
};

export function createCurrentFile(host: Host, target: WorkspaceFileTarget): CurrentFileModel {
  const externalPath = isExternalFilePath(target.path) ? target.path.absolute : undefined;
  const isAttachment = isAttachmentFilePath(target.path);
  const nonWorkspace = !isWorkspacePath(target.path);
  const isDocx = isDocxFileName(target.title);
  const isSpreadsheet = isSpreadsheetFileName(target.title);
  const isCsv = isCsvFileName(target.title);
  const isPdf = isPdfFileName(target.title);
  const isMedia = isMediaFileName(target.title);
  const readOnly = nonWorkspace || isDocx || isMedia;
  const state = signal<FileState>({ kind: 'idle' });
  const buffer = signal<FileBuffer | null>(null);
  const saving = signal(false);
  const revision = signal(0);
  const saveError = createText();
  let pendingSave: Promise<boolean> | undefined;
  const dirty = () => {
    const b = buffer();
    return b !== null && b.original !== b.text;
  };
  const stale = signal(false);
  const hasMethodProbe = typeof host.hasMethod === 'function';
  const directorySupported = signal<boolean | null>(
    isAttachment ? false : hasMethodProbe ? null : typeof host.query === 'function',
  );
  let directoryProbe: Promise<void> | undefined;
  function probeDirectorySupport(force = false) {
    if (isAttachment || !hasMethodProbe) return;
    if (!force && (directorySupported() !== null || directoryProbe)) return;
    const run = host
      .hasMethod('agent', 'listDirectory')
      .then(
        (supported) => {
          if (alive) directorySupported.set(supported);
        },
        () => {
          // Do not mask transport failures behind legacy fallback; let listDirectory surface errors.
          if (alive) directorySupported.set(true);
        },
      )
      .finally(() => {
        if (directoryProbe === run) directoryProbe = undefined;
      });
    directoryProbe = run;
  }
  const anchor = signal<WorkspaceFileAnchor | undefined>(target.anchor);
  let alive = true;
  let active = false;
  let watching: Watching | null = null;
  let reading: Reading | null = null;
  const ownsWatch = (watch: Watching) => alive && active && watching === watch;
  const ownsRead = (read: Reading, watch: Watching | null) =>
    alive && active && reading === read && (watch === null || watching === watch);
  const stopRead = () => {
    const previous = reading;
    reading = null;
    return close(previous);
  };
  const stop = () => {
    const previous = watching;
    watching = null;
    void close(previous).catch(() => {});
    void stopRead().catch(() => {});
  };
  const failWatch = (watch: Watching, reason: unknown) => {
    if (!ownsWatch(watch)) return;
    stop();
    stale.set(true);
    state.set({
      kind: 'error',
      message: errorText(reason, 'Could not read the file.'),
      previous: captured(state()),
    });
  };
  const readDocxPreview = () =>
    host.query('agent', 'readDocxPreview', {
      sessionId: target.sessionId,
      path: target.path,
    });
  const probeVersion = (expectedVersion?: string) =>
    host.query('agent', 'readFileRange', {
      sessionId: target.sessionId,
      path: target.path,
      offset: 0,
      limit: 1,
      expectedVersion,
    });
  const matchesRangeHint = (file: TextFile, rangeVersion: string) =>
    file.version ===
    'sha256:' +
      createHash('sha256')
        .update(rangeVersion + file.digest)
        .digest('hex');
  const verifySelection = async (
    version: string,
    phase: 'watch' | 'submit' | 'retry' = 'submit',
  ): Promise<boolean> => {
    const file = state();
    if (!alive || !active || stale()) return false;
    if (file.kind === 'text') {
      if (file.version !== version || saving()) return false;
    } else if (file.kind === 'docx' || file.kind === 'pdf') {
      if (file.version !== version) return false;
    } else if (file.kind !== 'spreadsheet' || file.preview.version !== version) return false;
    const diskText = file.kind === 'text' && !isAttachment;
    const changes = watching?.changes;
    let matches: boolean;
    if (file.kind === 'docx' && !isAttachment && phase !== 'watch') {
      const result = await readDocxPreview();
      matches = result.kind === 'ready' && result.version === version;
    } else if (diskText && phase !== 'watch') {
      const opened = await host.readFile({
        sessionId: target.sessionId,
        path: target.path,
        expectedVersion: version,
      });
      try {
        const result = await opened.readFile();
        matches = result.kind === 'text' && result.version === version;
      } finally {
        await opened.close();
      }
    } else {
      const rangeVersion = file.kind === 'docx' ? file.rangeVersion : version;
      const result = await probeVersion(diskText ? undefined : rangeVersion);
      matches =
        result.kind === 'ready' &&
        (diskText ? matchesRangeHint(file, result.version) : result.version === rangeVersion);
    }
    if (!alive || !active || file !== state() || stale() || saving()) return false;
    if (matches) {
      if (changes === watching?.changes) return true;
      return phase === 'submit' && verifySelection(version, 'retry');
    }
    stale.set(true);
    return false;
  };
  const checkSelectionChange = async (watch: Watching) => {
    if (watch.checking) return;
    watch.checking = true;
    try {
      while (ownsWatch(watch) && !stale()) {
        const file = state();
        if (
          file.kind !== 'spreadsheet' &&
          file.kind !== 'text' &&
          file.kind !== 'docx' &&
          file.kind !== 'pdf'
        )
          break;
        const changes = watch.changes;
        try {
          await verifySelection(
            file.kind === 'spreadsheet' ? file.preview.version : file.version,
            'watch',
          );
        } catch (reason) {
          if (ownsWatch(watch) && state() === file)
            console.warn('Could not verify preview version', reason);
        }
        if (changes === watch.changes) break;
      }
    } finally {
      watch.checking = false;
    }
  };
  const read = (watch: Watching | null) => {
    if (watch ? !ownsWatch(watch) || !watch.ready : !alive || !active) return;
    const previous = reading;
    const request: Reading = { stream: null };
    const changes = watch?.changes ?? 0;
    reading = request;
    state.set({ kind: 'loading', previous: captured(state()) });
    void (async () => {
      await close(previous);
      if (!ownsRead(request, watch)) return;
      if (isDocx) {
        const raw = await readDocxPreview();
        if (!ownsRead(request, watch)) return;
        let result: CurrentFileView;
        switch (raw.kind) {
          case 'ready':
            result = {
              kind: 'docx',
              version: raw.version,
              rangeVersion: raw.rangeVersion,
              bytes: raw.bytes,
              markdown: raw.markdown,
              title: raw.title ?? undefined,
              author: raw.author ?? undefined,
              paragraphCount: raw.paragraphCount,
              wordCount: raw.wordCount,
              truncated: raw.truncated,
            };
            break;
          case 'absent':
            result = { kind: 'absent' };
            break;
          case 'changed':
            result = { kind: 'changed' };
            break;
          case 'unsupported':
            result = { kind: 'unsupported', fileKind: raw.fileKind };
            break;
          case 'encrypted':
            result = { kind: 'docx_error', errorKind: 'encrypted', bytes: raw.bytes };
            break;
          case 'invalid':
            result = {
              kind: 'docx_error',
              errorKind: 'invalid',
              bytes: raw.bytes,
              reason: raw.reason,
            };
            break;
        }
        const prev = captured(state());
        if (result.kind !== 'docx' || prev?.kind !== 'docx' || prev.version !== result.version) {
          revision.set(revision() + 1);
        }
        buffer.set(null);
        const changed = watch !== null && watch.changes !== changes;
        stale.set(result.kind === 'changed' || (changed && result.kind !== 'docx'));
        state.set(result);
        if (changed && result.kind === 'docx') void checkSelectionChange(watch);
        return;
      }
      if (isSpreadsheet) {
        const preview = await host.query('agent', 'previewSpreadsheet', {
          sessionId: target.sessionId,
          path: target.path,
          rowOffset: 0,
          rowLimit: SPREADSHEET_PAGE_ROWS,
        });
        if (!ownsRead(request, watch)) return;
        const result = mapSpreadsheetPreview(preview);
        const previousView = captured(state());
        if (
          result.kind !== 'spreadsheet' ||
          previousView?.kind !== 'spreadsheet' ||
          previousView.preview.version !== result.preview.version
        ) {
          revision.set(revision() + 1);
        }
        buffer.set(null);
        stale.set(result.kind === 'changed');
        state.set(result);
        if (watch && watch.changes !== changes) void checkSelectionChange(watch);
        return;
      }
      if (isMedia) {
        const range = await host.query('agent', 'readFileRange', {
          sessionId: target.sessionId,
          path: target.path,
          offset: 0,
          limit: 64 * 1024,
        });
        if (!ownsRead(request, watch)) return;
        let result: FileView;
        switch (range.kind) {
          case 'ready':
            if (range.mimeType.startsWith('audio/') || range.mimeType.startsWith('video/')) {
              result = {
                kind: 'media',
                totalBytes: range.totalBytes,
                version: range.version,
                mimeType: range.mimeType,
              };
            } else {
              result = { kind: 'binary', bytes: range.totalBytes };
            }
            break;
          case 'version_mismatch':
            result = { kind: 'changed' };
            break;
          case 'absent':
            result = { kind: 'absent' };
            break;
          case 'unsupported':
            result = { kind: 'unsupported', fileKind: range.fileKind };
            break;
        }
        revision.set(revision() + 1);
        buffer.set(null);
        stale.set((watch !== null && watch.changes !== changes) || result.kind === 'changed');
        state.set(result);
        return;
      }
      if (isPdf) {
        const range = await host.query('agent', 'readFileRange', {
          sessionId: target.sessionId,
          path: target.path,
          offset: 0,
          limit: PDF_INITIAL_PROBE_BYTES,
        });
        if (!ownsRead(request, watch)) return;
        let result: FileView;
        switch (range.kind) {
          case 'ready':
            result = {
              kind: 'pdf',
              totalBytes: range.totalBytes,
              version: range.version,
              mimeType: range.mimeType,
              initialChunkBase64: range.dataBase64,
              initialChunkBytes: range.bytesRead,
            };
            break;
          case 'version_mismatch':
            result = { kind: 'changed' };
            break;
          case 'absent':
            result = { kind: 'absent' };
            break;
          case 'unsupported':
            result = { kind: 'unsupported', fileKind: range.fileKind };
            break;
        }
        revision.set(revision() + 1);
        buffer.set(null);
        const changed = watch !== null && watch.changes !== changes;
        const verify = result.kind === 'pdf' && platform.idiom !== 'terminal';
        stale.set(result.kind === 'changed' || (changed && !verify));
        state.set(result);
        if (changed && verify) void checkSelectionChange(watch);
        return;
      }
      const opened: FileSubscription = await host.readFile({
        sessionId: target.sessionId,
        path: target.path,
      });
      if (!ownsRead(request, watch)) {
        await opened.close();
        return;
      }
      request.stream = opened;
      try {
        const result = await opened.readFile();
        await close(request);
        if (!ownsRead(request, watch)) return;
        let changed = result.kind === 'changed';
        if (externalPath && isCsv && result.kind === 'text') {
          const probe = await probeVersion().catch((reason) => {
            console.warn('Could not verify external CSV version', reason);
          });
          if (!ownsRead(request, watch)) return;
          changed = probe?.kind !== 'ready' || !matchesRangeHint(result, probe.version);
        }
        const previous = captured(state());
        const b = buffer();
        if (!dirty() && !saving()) {
          if (
            result.kind !== 'text' ||
            (b
              ? result.version !== b.version
              : previous?.kind !== 'text' || previous.version !== result.version)
          )
            revision.set(revision() + 1);
          buffer.set(null);
        } else if (b && !saving() && (result.kind !== 'text' || result.version !== b.version)) {
          saveError.set(message('File changed on disk.'));
        }
        const checkTable = isCsv && result.kind === 'text';
        stale.set(changed || (!checkTable && !!watch && watch.changes !== changes));
        state.set(result);
        if (checkTable && watch && watch.changes !== changes) void checkSelectionChange(watch);
      } finally {
        await close(request);
      }
    })()
      .catch((reason) => {
        if (ownsRead(request, watch))
          state.set({
            kind: 'error',
            message: errorText(reason, 'Could not read the file.'),
            previous: captured(state()),
          });
      })
      .finally(() => {
        if (reading === request) reading = null;
      });
  };
  const startWatch = () => {
    if (!alive || !active) return;
    stop();
    const watch: Watching = { stream: null, ready: false, changes: 0 };
    watching = watch;
    state.set({ kind: 'loading', previous: captured(state()) });
    void (async () => {
      for (let reconnects = 0; ownsWatch(watch); ) {
        let opened: WatchSubscription | null = null;
        try {
          opened = await host.subscribe('agent', 'watchFiles', {
            sessionId: target.sessionId,
            path: target.parent,
          });
          if (!ownsWatch(watch)) {
            await opened.close();
            return;
          }
          watch.stream = opened;
          for (;;) {
            const change = await opened.next();
            if (!ownsWatch(watch)) return;
            if (change === null) {
              if (reconnects < 5) {
                reconnects += 1;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('File updates ended. Retry to reconnect.');
            }
            reconnects = 0;
            if (change.kind === 'unavailable')
              throw new UiError(
                'The parent directory changed or is unavailable. Retry to reopen it.',
              );
            if (change.kind === 'ready') {
              watch.ready = true;
              read(watch);
            } else {
              watch.changes += 1;
              if (
                isSpreadsheet ||
                (isDocx && state().kind === 'docx') ||
                (isPdf && platform.idiom !== 'terminal' && state().kind === 'pdf') ||
                (isCsv && state().kind === 'text')
              )
                void checkSelectionChange(watch);
              else stale.set(true);
            }
          }
        } catch (reason) {
          if (!ownsWatch(watch)) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          throw reason;
        } finally {
          if (opened && watch.stream === opened) {
            watch.stream = null;
            await opened.close().catch(() => {});
          }
        }
      }
    })().catch((reason) => failWatch(watch, reason));
  };
  const write = async (b: FileBuffer) => {
    if (!isWorkspacePath(target.path)) return true;
    try {
      const { reply } = await host.saveFile(
        { sessionId: target.sessionId, path: target.path, expectedVersion: b.version },
        b.text,
      );
      const result = settingsValue(reply) as Output<'agent', 'saveFile'>;
      if (result.kind === 'conflict') {
        if (isCsv) stale.set(true);
        saveError.set(message('File changed on disk.'));
        return false;
      }
      buffer.set({ ...b, version: result.version, original: b.text, text: buffer()!.text });
      model.refresh();
      return true;
    } catch (reason) {
      saveError.set(errorText(reason, 'Could not save the file.'));
      return false;
    }
  };
  const suspend = () => {
    if (!active) return;
    active = false;
    model.selectionQuestion?.detach();
    if (alive) void model.save();
    stop();
    const previous = captured(state());
    if (state().kind === 'loading') state.set(previous ?? { kind: 'idle' });
    if (previous && !isAttachment) stale.set(true);
  };
  const model: CurrentFileModel = {
    target,
    readOnly,
    externalPath,
    selectionQuestion:
      isSpreadsheet || isCsv || isDocx || isPdf ? createSelectionQuestion() : undefined,
    verifySelection,
    anchor,
    ...diskFileActions(host, platform.idiom, target.sessionId, target.path),
    loadSpreadsheetPage: isSpreadsheet
      ? (request) =>
          host.query('agent', 'previewSpreadsheet', {
            sessionId: target.sessionId,
            path: target.path,
            sheet: request.sheet,
            rowOffset: request.rowOffset,
            rowLimit: request.rowLimit,
            expectedVersion: request.expectedVersion,
          })
      : undefined,
    readRange: isPdf
      ? (offset, limit, expectedVersion) =>
          host.query('agent', 'readFileRange', {
            sessionId: target.sessionId,
            path: target.path,
            offset,
            limit,
            expectedVersion,
          })
      : undefined,
    pdfViewerUrl: host.pdfViewerUrl,
    pdfViewerOrigin: host.pdfViewerOrigin,
    browseDirectory:
      typeof host.query === 'function' && !isAttachmentFilePath(target.path)
        ? (path) => readPreviewDirectory(host, target.sessionId, path)
        : undefined,
    directorySupported: () => {
      if (directorySupported() === null) probeDirectorySupport();
      return directorySupported();
    },
    pathLabel: typeof host.pathLabel === 'function' ? (path) => host.pathLabel(path) : undefined,
    setAnchor(next) {
      anchor.set(next);
    },
    state,
    buffer,
    dirty,
    saving,
    saveError,
    revision,
    edit(text) {
      if (readOnly) return;
      let b = buffer();
      if (!b) {
        const view = captured(state());
        if (view?.kind !== 'text') return;
        const original = view.rows.originalText();
        if (text === original) return;
        b = { view, version: view.version, original, text: original };
      }
      buffer.set({ ...b, text });
    },
    async save() {
      if (readOnly) return true;
      if (pendingSave) return (await pendingSave) && model.save();
      const b = buffer();
      if (!b || !dirty()) return true;
      saving.set(true);
      saveError.set('');
      pendingSave = write(b).finally(() => {
        pendingSave = undefined;
        saving.set(false);
      });
      return pendingSave;
    },
    discard() {
      if (saving()) return;
      buffer.set(null);
      saveError.set('');
      revision.set(revision() + 1);
      model.refresh();
    },
    stale,
    activate() {
      if (!alive || active) return;
      active = true;
      if (nonWorkspace) read(null);
      else startWatch();
    },
    suspend,
    refresh() {
      if (!alive || !active) return;
      if (nonWorkspace) read(null);
      else if (watching?.ready) read(watching);
      else startWatch();
    },
    dispose() {
      alive = false;
      suspend();
    },
  };
  return model;
}

export function CurrentFile(props: {
  selectionAsk?: SelectionDelivery;
  model: CurrentFileModel;
  openImageViewer: OpenImageViewer;
  navigation?: FileCodeNavigation;
  canAsk?: () => boolean;
  onAsk?(quote: QuoteRef): boolean;
  openFile?: (target: WorkspaceFileTarget) => void;
}) {
  const theme = () => useResolvedTheme();
  const model = props.model;
  const question = model.selectionQuestion;
  const selection: SelectionAsk | undefined = question && {
    question,
    delivery: props.selectionAsk,
    get source() {
      if (model.state().kind === 'docx' || model.state().kind === 'pdf')
        return basenameLabel(model.target.title);
      return selectionQuoteSource(model.target, tr('Attachment'));
    },
    verify: model.verifySelection,
    current: () => {
      const state = model.state();
      if (model.stale()) return false;
      if (state.kind === 'spreadsheet' || state.kind === 'docx' || state.kind === 'pdf')
        return true;
      const buffer = model.buffer();
      return state.kind === 'text' && (!buffer || buffer.version === state.version);
    },
  };
  const view = () => model.buffer()?.view ?? captured(model.state());
  const textCapture = computed(
    () => {
      const value = view();
      return value?.kind === 'text' ? value : null;
    },
    { equals: (left, right) => left === right },
  );
  const copying = signal(false);
  const copyReceipt = signal<{
    version: string;
    digest: string;
    failed: boolean;
    message: UiText;
  } | null>(null);
  let mounted = true;
  cleanup(() => {
    mounted = false;
  });
  const copyAction = computed(() => {
    const original = textCapture();
    if (original === null) return undefined;
    const owns = () => mounted && textCapture() === original;
    const copy = async () => {
      if (!owns() || copying()) return;
      copying.set(true);
      copyReceipt.set(null);
      try {
        await Clipboard.writeText(model.buffer()?.text ?? original.rows.originalText());
        if (owns())
          copyReceipt.set({
            version: original.version,
            digest: original.digest,
            failed: false,
            message: '',
          });
      } catch (reason) {
        if (owns()) {
          copyReceipt.set(null);
          toast.show({
            id: 'current-file.copy',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not copy to the clipboard.')),
          });
        }
      } finally {
        if (mounted) copying.set(false);
      }
    };
    return inputAction(copy, null);
  });
  const copied = () => {
    const receipt = copyReceipt();
    const original = textCapture();
    return receipt &&
      original &&
      receipt.version === original.version &&
      receipt.digest === original.digest
      ? receipt
      : null;
  };
  const isDirectoryCapability = () => {
    if (!model.browseDirectory) return false;
    return model.directorySupported ? model.directorySupported() : true;
  };
  const isDirectoryPreview = () => {
    const value = view();
    return (
      value?.kind === 'unsupported' &&
      value.fileKind === 'directory' &&
      !isMacOsAppBundlePath(model.externalPath ?? model.target.title, platform.os) &&
      isDirectoryCapability() === true
    );
  };
  const readable = () => {
    const value = view();
    return (
      value?.kind === 'image' ||
      value?.kind === 'text' ||
      value?.kind === 'docx' ||
      value?.kind === 'spreadsheet' ||
      value?.kind === 'pdf' ||
      value?.kind === 'media' ||
      isDirectoryPreview()
    );
  };
  const emptyHeight = signal(0);
  const error = () => {
    const value = model.state();
    return value.kind === 'error' ? renderText(value.message) : '';
  };
  const failed = () => model.state().kind === 'error';
  const notice = () => {
    const value = view();
    switch (value?.kind) {
      case 'absent':
        return tr('This file no longer exists.');
      case 'changed':
        return tr('This file changed while it was being read. Refresh to capture it again.');
      case 'binary':
        return tr('Binary file · {bytes} bytes. A text preview is unavailable.', {
          bytes: value.bytes,
        });
      case 'docx_error':
        if (value.errorKind === 'encrypted') {
          return tr(
            'This Word document is password-protected or encrypted and cannot be previewed.',
          );
        }
        if (value.reason === 'xml_too_large') {
          return tr('This Word document is too large to preview safely.');
        }
        return tr('This Word document appears to be corrupted or unreadable.');
      case 'spreadsheet_too_large':
        return tr(
          'This spreadsheet ({size}) exceeds the {limit} preview limit. Open it in the default app to view.',
          {
            size: formatSpreadsheetBytes(value.bytes),
            limit: formatSpreadsheetBytes(value.maxBytes),
          },
        );
      case 'spreadsheet_invalid':
        switch (value.reason) {
          case 'password_protected':
            return tr('This spreadsheet is password-protected and cannot be previewed.');
          case 'unsafe_archive':
            return tr(
              'This spreadsheet archive exceeded safety decompression limits and was not opened.',
            );
          case 'unsupported_format':
            return tr('This spreadsheet format is not supported for preview.');
          default:
            return tr('This spreadsheet could not be parsed. It may be corrupted or incomplete.');
        }
      case 'unsupported':
        if (
          value.fileKind === 'directory' &&
          !isMacOsAppBundlePath(model.externalPath ?? model.target.title, platform.os) &&
          isDirectoryCapability() === null
        ) {
          return tr('Loading files…');
        }
        return tr('This {kind} cannot be previewed.', {
          kind:
            value.fileKind === 'symlink'
              ? tr('symbolic link')
              : value.fileKind === 'directory'
                ? isMacOsAppBundlePath(model.externalPath ?? model.target.title, platform.os)
                  ? tr('application bundle')
                  : tr('directory')
                : value.fileKind === 'file'
                  ? tr('file')
                  : tr('other'),
        });
      default:
        return '';
    }
  };
  const emptyReveal = () => {
    const value = model.state();
    return (
      value.kind === 'binary' ||
      value.kind === 'docx_error' ||
      value.kind === 'spreadsheet_too_large' ||
      value.kind === 'spreadsheet_invalid' ||
      (value.kind === 'unsupported' &&
        (value.fileKind === 'directory' || (model.readOnly && value.fileKind === 'symlink')))
    );
  };
  const emptyOpenDefault = () => {
    const value = model.state();
    return (
      value.kind === 'binary' ||
      value.kind === 'docx_error' ||
      value.kind === 'spreadsheet_too_large' ||
      value.kind === 'spreadsheet_invalid'
    );
  };
  const emptyMessage = () => {
    if (failed()) return error();
    if (model.state().kind === 'loading') return tr('Reading current file…');
    return notice();
  };

  const isAskableKind = (kind: FileState['kind']) =>
    kind === 'text' ||
    kind === 'image' ||
    kind === 'docx' ||
    kind === 'spreadsheet' ||
    kind === 'pdf' ||
    kind === 'media';
  const askEnabled = () =>
    Boolean(
      props.onAsk && (props.canAsk ? props.canAsk() : true) && isAskableKind(model.state().kind),
    );
  const askWholeFile = () => {
    if (!props.onAsk) return;
    props.onAsk(
      buildStageFileQuote({
        fileRef: model.externalPath ?? model.target.title,
        title: model.target.title,
        isAttachment: isAttachmentFilePath(model.target.path),
        fileLabel: tr('File'),
        attachmentLabel: tr('Attachment'),
      }),
    );
  };
  const nonTextTopBar = () => {
    const kind = model.state().kind;
    if (kind !== 'image' && kind !== 'media' && kind !== 'changed') return false;
    return Boolean(
      (kind !== 'changed' && askEnabled()) ||
        model.externalPath ||
        model.reveal ||
        model.openInDefaultApp,
    );
  };

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      {question ? (
        <SelectionQuestionGuard
          question={question}
          textSelection={isDocxFileName(model.target.title) || isPdfFileName(model.target.title)}
        />
      ) : undefined}
      <If when={nonTextTopBar()}>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 4 }}
        >
          <ExternalPathLabel path={model.externalPath} />
          <If when={askEnabled()}>
            <AskFileAction hasSelection={false} onPress={askWholeFile} />
          </If>
          <RevealFile model={model} />
          <OpenExternalFile model={model} />
        </View>
      </If>
      <If when={!readable()}>
        <Scroll
          accessibilityLabel={tr('File preview status')}
          onLayout={({ bounds: frame }) => emptyHeight.set(frame.size.height)}
          style={{ flex: 1, minHeight: 0 }}
        >
          <If
            when={failed() && model.state().kind !== 'loading'}
            else={
              <View
                style={{
                  minHeight: emptyHeight(),
                  padding: 16,
                  gap: 16,
                  justifyContent: 'center',
                  alignItems: 'center',
                }}
              >
                <View
                  accessibilityElementsHidden
                  style={[
                    {
                      width: 32,
                      height: 32,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: theme().surfaces.group.background,
                      alignItems: 'center',
                      justifyContent: 'center',
                    },
                    { pointerEvents: 'none' },
                  ]}
                >
                  <Icon name="file" color={theme().colors.muted} />
                </View>
                <Text
                  style={[
                    {
                      ...resolveReadingTextStyle(theme()),
                      width: '100%',
                      color: theme().colors.secondary,
                      textAlign: 'center',
                    },
                    { userSelect: 'none' },
                  ]}
                >
                  {emptyMessage()}
                </Text>
                <If when={Boolean(model.externalPath)}>
                  <Text
                    style={{
                      ...resolveCodeTextStyle(theme()),
                      fontSize: FONT_SIZES.caption,
                      color: theme().colors.muted,
                      textAlign: 'center',
                    }}
                  >
                    {model.externalPath!}
                  </Text>
                </If>
                <If when={emptyReveal() || emptyOpenDefault()}>
                  <View
                    style={{
                      flexDirection: 'row',
                      flexWrap: 'wrap',
                      justifyContent: 'center',
                      gap: 8,
                    }}
                  >
                    <If when={emptyReveal()}>
                      <RevealFile model={model} primary />
                    </If>
                    <If when={emptyOpenDefault()}>
                      <OpenExternalFile model={model} primary />
                    </If>
                  </View>
                </If>
                <If when={view()?.kind === 'changed' && model.state().kind !== 'loading'}>
                  <RetryCurrentFile model={model} />
                </If>
              </View>
            }
          >
            <RegionEmptyError
              tone="danger"
              icon="file"
              title={error()}
              retry={inputAction(model.refresh, null)}
              style={{ minHeight: emptyHeight() }}
            />
          </If>
        </Scroll>
      </If>
      <If when={isDirectoryPreview()}>
        <DirectoryPreview model={model} openFile={props.openFile} />
      </If>
      <Each
        of={!isDirectoryPreview() && readable() && view() ? [view()!] : []}
        key={(value) =>
          value.kind === 'text'
            ? 'editor'
            : value.kind === 'docx'
              ? 'docx'
              : value.kind === 'spreadsheet'
                ? 'spreadsheet'
                : value.kind === 'pdf'
                  ? 'pdf'
                  : value.kind === 'media'
                    ? 'media'
                    : value
        }
      >
        {(value) => {
          const snapshot = value();
          if (snapshot.kind === 'text')
            return (
              <SourceEditorView
                model={model}
                view={() => value() as TextFile}
                copyAction={copyAction}
                copied={copied}
                navigation={props.navigation}
                canAsk={askEnabled}
                tableAsk={selection}
                onAsk={props.onAsk}
              />
            );
          if (snapshot.kind === 'docx')
            return (
              <DocxDocumentView
                ask={selection!}
                view={() => value() as DocxFileView}
                onRefresh={model.externalPath ? inputAction(model.refresh, null) : undefined}
                openInDefaultApp={model.openInDefaultApp}
                statusBanner={<CapturedFileStatus model={model} />}
                externalPathLabel={
                  model.externalPath ? <ExternalPathLabel path={model.externalPath} /> : undefined
                }
                askButton={
                  <If when={askEnabled()}>
                    <AskFileAction fileLabel hasSelection={false} onPress={askWholeFile} />
                  </If>
                }
                revealButton={<RevealFile model={model} />}
                openExternalButton={<OpenExternalFile model={model} />}
              />
            );
          if (snapshot.kind === 'spreadsheet')
            return (
              <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
                <If when={Boolean(model.externalPath)}>
                  <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                    <ExternalPathLabel path={model.externalPath} />
                  </View>
                </If>
                <CapturedFileStatus model={model} />
                <SpreadsheetView
                  ask={selection!}
                  initial={() => (value() as SpreadsheetReadyFile).preview}
                  loadPage={(request) =>
                    model.loadSpreadsheetPage
                      ? model.loadSpreadsheetPage(request)
                      : Promise.reject(new UiError('Could not load this sheet.'))
                  }
                  onRefresh={model.refresh}
                  onOpenInDefaultApp={
                    model.openInDefaultApp
                      ? inputAction(async () => {
                          try {
                            await model.openInDefaultApp!();
                          } catch (reason) {
                            toast.show({
                              id: 'current-file.open',
                              tone: 'danger',
                              message: renderText(errorText(reason, 'Could not open this item.')),
                            });
                          }
                        }, null)
                      : undefined
                  }
                  actions={
                    props.onAsk || model.reveal || model.openInDefaultApp ? (
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 4,
                          flexShrink: 0,
                        }}
                      >
                        <If when={askEnabled()}>
                          <AskFileAction fileLabel hasSelection={false} onPress={askWholeFile} />
                        </If>
                        <RevealFile model={model} />
                        <OpenExternalFile model={model} />
                      </View>
                    ) : undefined
                  }
                />
              </View>
            );
          if (snapshot.kind === 'pdf')
            return (
              <PdfViewer
                ask={selection!}
                model={model}
                pdf={() => value() as PdfFileView}
                askButton={
                  <If when={askEnabled()}>
                    <AskFileAction fileLabel hasSelection={false} onPress={askWholeFile} />
                  </If>
                }
              />
            );
          if (snapshot.kind === 'media')
            return (
              <MediaViewer
                request={workspaceMediaRequest(model.target)}
                name={model.target.title}
                mimeType={snapshot.mimeType}
                bytes={snapshot.totalBytes}
                revision={model.revision}
              />
            );
          if (snapshot.kind === 'image')
            return (
              <FileImage model={model} view={snapshot} openImageViewer={props.openImageViewer} />
            );
          return <View />;
        }}
      </Each>
    </View>
  );
}

type HoverCardState = {
  anchor: Bounds;
  position: EditorPosition;
  symbol: string;
  backendLabel: string;
  markdown: string;
};

type FileDraftNote = {
  editId?: string;
  startLine: number;
  endLine: number;
  initialComment?: string;
};

// NSH's code editor returns LF. Keep the separators of existing lines, including mixed-EOL files.
function sourceLineEndings(previous: string, edited: string): string {
  if (!previous.includes('\r')) return edited;
  const endings = previous.match(/\r\n|[\r\n]/g)!;
  if (!endings.includes('\n') && !endings.includes('\r')) return edited.replaceAll('\n', '\r\n');
  const after = edited.split('\n');
  const delta = after.length - 1 - endings.length;
  let tail = 0;
  if (delta !== 0) {
    const before = previous.split(/\r\n|[\r\n]/);
    while (
      tail < Math.min(before.length, after.length) &&
      before[before.length - 1 - tail] === after[after.length - 1 - tail]
    )
      tail++;
  }
  const changedEnd = after.length - tail;
  return after
    .map((line, i) => {
      if (i === after.length - 1) return line;
      const old = i >= changedEnd - 1 ? i - delta : i;
      return line + (endings[old] ?? endings[Math.max(0, changedEnd - delta - 1)] ?? endings[0]);
    })
    .join('');
}

function FileAction(props: {
  label: string;
  icon?: Parameters<typeof Icon>[0]['name'];
  iconInMenu?: Parameters<typeof Icon>[0]['name'];
  disabled?: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const actionText = () =>
    resolveInteractiveSurfaceTextColors(theme(), props.iconInMenu ? 'floating' : 'panel');
  return (
    <Button
      emphasis="quiet"
      surface={props.iconInMenu ? 'floating' : 'panel'}
      accessibilityLabel={props.label}
      tooltip={props.icon ? props.label : undefined}
      onPress={props.onPress}
      disabled={props.disabled}
      style={
        props.iconInMenu
          ? { ...resolveMenuRowStyle(theme()), flexDirection: 'row', alignItems: 'center', gap: 8 }
          : {
              ...resolveControlStyle(theme()),
              minHeight: 28,
              height: 28,
              paddingHorizontal: 7,
              paddingVertical: 0,
              alignItems: 'center',
              justifyContent: 'center',
            }
      }
      focusStyle={resolveControlFocusStyle(theme())}
    >
      <If when={props.icon || props.iconInMenu}>
        <Icon name={(props.icon ?? props.iconInMenu)!} size={14} color={actionText().secondary} />
      </If>
      <If when={!props.icon}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: actionText().text }}>
          {props.label}
        </Text>
      </If>
    </Button>
  );
}

function ExternalPathLabel(props: { path?: string }) {
  const theme = () => useResolvedTheme();
  if (!props.path) return null;
  const fullPath = props.path;
  return (
    <Text
      tooltip={<Tooltip content={fullPath} />}
      style={{
        ...resolveCodeTextStyle(theme()),
        fontSize: FONT_SIZES.caption,
        color: theme().colors.muted,
        flex: 1,
        minWidth: 0,
        numberOfLines: 1,
        textOverflow: 'ellipsis',
      }}
    >
      {fullPath}
    </Text>
  );
}

function RevealFile(props: { model: CurrentFileModel; primary?: boolean }) {
  const reveal = props.model.reveal;
  if (!reveal) return null;
  return (
    <FileAction
      label={revealLabel()}
      icon={props.primary ? undefined : 'folder'}
      onPress={inputAction(() => runFileAction('reveal', reveal), null)}
    />
  );
}

function AskFileAction(props: { fileLabel?: boolean; hasSelection: boolean; onPress(): void }) {
  const theme = () => useResolvedTheme();
  const panelText = () => resolveInteractiveSurfaceTextColors(theme(), 'panel');
  const tooltipText = () =>
    props.hasSelection ? tr('Ask about selection') : tr('Ask about this file');
  return (
    <Button
      emphasis="quiet"
      surface="panel"
      accessibilityLabel={tooltipText()}
      tooltip={tooltipText()}
      onPress={inputAction(props.onPress, null)}
      style={{
        ...resolveControlStyle(theme()),
        minHeight: 28,
        height: theme().terminal ? undefined : 28,
        paddingHorizontal: 8,
        paddingVertical: theme().terminal ? resolveControlStyle(theme()).paddingVertical : 0,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 5,
      }}
      focusStyle={resolveControlFocusStyle(theme())}
    >
      <Icon name="snippet" size={14} color={panelText().secondary} />
      <Text style={{ ...resolveSecondaryTextStyle(theme()), color: panelText().text }}>
        {props.fileLabel ? tr('Ask about this file') : tr('Ask')}
      </Text>
    </Button>
  );
}

function OpenExternalFile(props: { model: CurrentFileModel; primary?: boolean }) {
  const open = props.model.openInDefaultApp;
  if (!open) return null;
  return (
    <FileAction
      label={tr('Open in default app')}
      icon={props.primary ? undefined : 'arrow'}
      onPress={inputAction(() => runFileAction('openInDefaultApp', open), null)}
    />
  );
}

function SvgPreview(props: { source: () => string; title: string; onOpenSource: () => void }) {
  const theme = () => useResolvedTheme();
  const uri = resource(props.source, (svg) => nativeHost.diagramImage(svg, true));
  const fail = (reason: string) => {
    props.onOpenSource();
    toast.show({
      id: 'current-file.svg',
      tone: 'warning',
      message:
        reason === 'svg_image_omitted'
          ? tr('SVG preview cannot display embedded or linked images. Showing source.')
          : tr('Diagram unavailable: {reason}', { reason }),
    });
  };
  effect(() => {
    if (uri.state() === 'errored') fail(errorMessage(uri.error()));
  });
  return (
    <If
      when={uri.state() === 'ready'}
      else={
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
          {tr('Rendering diagram…')}
        </Text>
      }
    >
      <View
        style={{
          flex: 1,
          minHeight: 0,
          padding: 16,
          borderRadius: resolveThemeNominalRadius(theme(), 8),
          backgroundColor: withAlpha(theme().colors.text, 0.45),
        }}
      >
        <Image
          src={uri()!}
          role="image"
          accessibilityLabel={props.title}
          onError={({ message }) => fail(message)}
          style={[{ flex: 1, minHeight: 0, width: '100%' }, { objectFit: 'contain' }]}
        />
      </View>
    </If>
  );
}

function DirectoryPreview(props: {
  model: CurrentFileModel;
  openFile?: (target: WorkspaceFileTarget) => void;
}) {
  const theme = () => useResolvedTheme();
  const model = props.model;
  if (isAttachmentFilePath(model.target.path)) return null;
  const rootPath: PreviewFileReadPath = model.target.path;
  const rootKey = previewPathKey(rootPath);
  const expanded = signal<string[]>([]);
  const readers = signal(new Map<string, PreviewDirectoryReader>());
  const readerEpoch = signal(0);
  const recovery = createDirectoryRecoveryState();

  const isAppBundleEntry = (entry: PreviewDirectoryEntry) =>
    entry.kind === 'directory' &&
    isMacOsAppBundlePath('absolute' in entry.path ? entry.path.absolute : entry.name, platform.os);

  function closeAll() {
    for (const reader of readers().values()) reader.close();
    readers.set(new Map());
  }

  effect(() => {
    readerEpoch();
    const browse = model.browseDirectory;
    if (!browse) return;
    const opened = new Set(expanded());
    const previous = untracked(readers);
    const keep = new Map<string, PreviewDirectoryReader>();
    const visited = new Set<string>();
    function visit(
      path: PreviewFileReadPath,
      ancestorKeys: ReadonlySet<string>,
      ancestorIdentities: ReadonlySet<string>,
      depth: number,
    ) {
      const key = previewPathKey(path);
      if (ancestorKeys.has(key) || visited.has(key)) return;
      visited.add(key);
      const reader = previous.get(key) ?? untracked(() => browse!(path));
      keep.set(key, reader);
      if (depth >= MAX_DIRECTORY_PREVIEW_DEPTH) return;
      const identity = reader.identity();
      if (identity && ancestorIdentities.has(identity)) return;
      const nextAncestorKeys = new Set(ancestorKeys);
      nextAncestorKeys.add(key);
      const nextAncestorIdentities = new Set(ancestorIdentities);
      if (identity) nextAncestorIdentities.add(identity);
      for (const entry of reader.entries()) {
        if (entry.kind === 'directory' && !isAppBundleEntry(entry)) {
          const childKey = previewPathKey(entry.path);
          if (opened.has(childKey)) {
            visit(entry.path, nextAncestorKeys, nextAncestorIdentities, depth + 1);
          }
        }
      }
    }
    visit(rootPath, new Set(), new Set(), 0);
    for (const [key, reader] of previous) {
      if (!keep.has(key)) reader.close();
    }
    if (previous.size !== keep.size || [...keep.keys()].some((key) => !previous.has(key))) {
      readers.set(keep);
    }
  });

  cleanup(() => untracked(closeAll));

  const rootReader = () => readers().get(rootKey);
  effect(() => {
    const reader = rootReader();
    if (!reader) return;
    const code = reader.errorCode();
    const loading = reader.loading();
    if (recovery.onRootState(code, loading) === 'recover') {
      untracked(() => {
        closeAll();
        readerEpoch.set(readerEpoch() + 1);
        model.refresh();
      });
    }
  });

  const tree = computed(() => {
    const snapshots = new Map<string, DirectorySnapshot>();
    for (const [key, reader] of readers()) {
      snapshots.set(key, {
        directoryIdentity: reader.identity(),
        entries: reader.entries(),
        loading: reader.loading(),
        error: reader.error(),
        next: reader.next(),
        hasOmittedEntries: reader.hasOmittedEntries(),
      });
    }
    return buildDirectoryPreviewTree({
      rootKey,
      snapshots,
      expanded: new Set(expanded()),
      isAppBundle: isAppBundleEntry,
      labels: {
        loading: tr('Loading files…'),
        empty: tr('This directory is empty.'),
        omitted: tr('Some items in this directory cannot be displayed.'),
        link: tr('Link'),
        unsupported: tr('Unsupported'),
        appBundle: tr('Application'),
        cycle: tr('Circular folder reference'),
        depthLimit: tr('Maximum folder depth reached'),
      },
    });
  });

  const rootError = () => rootReader()?.error() ?? '';
  const rootLoading = () => rootReader()?.loading() ?? false;
  const emptyStatus = () =>
    rootError() ||
    (tree().items.length
      ? ''
      : rootLoading()
        ? tr('Loading files…')
        : rootReader()?.hasOmittedEntries()
          ? tr('Some items in this directory cannot be displayed.')
          : tr('This directory is empty.'));

  const refresh = () => {
    recovery.reset();
    model.refresh();
    const active = readers();
    if (!active.has(rootKey)) {
      readerEpoch.set(readerEpoch() + 1);
      return;
    }
    batch(() => {
      for (const reader of active.values()) reader.refresh();
    });
  };

  const open = (id: string) => {
    const entry = tree().files.get(id);
    if (!entry || !props.openFile) return;
    props.openFile(
      buildChildFileTarget({
        sessionId: model.target.sessionId,
        entry,
        parentPathOf,
        pathLabel: (path) => model.pathLabel?.(path) ?? entry.name,
      }),
    );
  };

  const demand = (id: string) => {
    const dirKey = tree().moreTargets.get(id);
    if (dirKey) readers().get(dirKey)?.more();
  };

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <View
        style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 4 }}
      >
        <ExternalPathLabel path={model.externalPath ?? model.target.title} />
        <FileAction label={tr('Refresh')} icon="refresh" onPress={refresh} />
        <RevealFile model={model} />
      </View>
      <If
        when={Boolean(rootError()) && tree().items.length === 0}
        else={
          <>
            <If when={Boolean(rootError() || tree().childError)}>
              <InlineCallout
                tone="danger"
                message={rootError() || tree().childError}
                action={{ label: tr('Refresh'), onPress: refresh }}
              />
            </If>
            <If when={!rootError() && Boolean(emptyStatus())}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  padding: 6,
                  color: theme().colors.muted,
                }}
              >
                {emptyStatus()}
              </Text>
            </If>
            <NativeFileTree
              label={model.target.title}
              items={tree().items}
              expanded={expanded()}
              setExpanded={(ids) => expanded.set(ids)}
              open={open}
              demand={demand}
              detail={(id) => (
                <If when={Boolean(tree().notes.get(id))}>
                  <Text
                    style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                  >
                    {tree().notes.get(id)}
                  </Text>
                </If>
              )}
            />
          </>
        }
      >
        <RegionEmptyError
          tone="danger"
          icon="folder"
          title={rootError()}
          action={
            model.reveal
              ? {
                  label: revealLabel(),
                  onPress: inputAction(() => runFileAction('reveal', model.reveal!), null),
                }
              : undefined
          }
          secondaryAction={
            model.reveal
              ? {
                  label: tr('Retry'),
                  onPress: inputAction(refresh, null),
                }
              : undefined
          }
          retry={model.reveal ? undefined : inputAction(refresh, null)}
          style={{ flex: 1 }}
        />
      </If>
    </View>
  );
}

function SourceEditorView(props: {
  tableAsk?: SelectionAsk;
  model: CurrentFileModel;
  view: () => Extract<FileView, { kind: 'text' }>;
  copyAction: () => (() => void) | undefined;
  copied: () => { failed: boolean; message: UiText } | null;
  navigation?: FileCodeNavigation;
  canAsk?: () => boolean;
  onAsk?(quote: QuoteRef): boolean;
}) {
  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', { includeSelected: true });
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const floatingBtnFg = () =>
    resolveButtonRecipe(theme(), { emphasis: 'default', surface: 'floating' }).foregroundColor;
  const model = props.model;
  const fileMenu = signal(false);
  const tabular = isCsvFileName(model.target.title);
  const svg =
    platform.idiom === 'desktop' && platform.os !== 'web' && /\.svg$/i.test(model.target.title);
  const markdown = /\.(?:md|markdown|mdown|mkd)$/i.test(model.target.title);
  const csvAsk = signal<TableAskController | null>(null);
  const preview = signal(
    (tabular && model.selectionQuestion?.editing()) ||
      ((tabular || svg || markdown) &&
        !model.target.rawSource &&
        !model.anchor() &&
        props.view().bytes <= AUTO_PREVIEW_BYTES),
  );
  const leaveTable = (next: () => void) => {
    const ask = csvAsk();
    if (ask) ask.leave(next);
    else next();
  };
  const previewPlace = readingPlace(model, 'preview');
  const sourcePlace = readingPlace(model, 'source');
  const softWrap = signal(false);
  const finding = signal(false);
  const findQuery = signal('');
  const caseSensitive = signal(false);
  const wholeWord = signal(false);
  const searchResult = signal<EditorSearchResult>({ count: 0 });
  const selections = signal<EditorSelection[]>([]);
  const flashRange = signal<EditorRange | null>(null);
  const hoverCard = signal<HoverCardState | null>(null);
  const lastHover = signal<HoverCardState | null>(null);
  effect(() => {
    const current = hoverCard();
    if (current !== null) lastHover.set(current);
  });
  const shownHover = () => hoverCard() ?? lastHover();
  const draftNote = signal<FileDraftNote | null>(null);

  let editorRef: EditorRef | undefined;
  let containerNode: ViewRef | undefined;
  const containerFocused = signal(false);
  const findFocused = signal(false);
  let flashTimer: ReturnType<typeof setTimeout> | undefined;
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;
  let hoverSeq = 0;
  let pointerInHover = false;

  cleanup(() => {
    clearTimeout(flashTimer);
    clearTimeout(hoverTimer);
  });

  if (!model.readOnly && desktopAvailable && platform.idiom !== 'terminal') {
    cleanup(
      currentWindow().on('focusChange', ({ focused }) => {
        if (!focused) void model.save();
      }),
    );
  }

  const originalText = computed(() => model.buffer()?.original ?? props.view().rows.originalText());
  const editorValue = (text: string) => text.replace(/\r\n?/g, '\n');
  const originalValue = computed(() => editorValue(originalText()));
  const fullText = () => model.buffer()?.text ?? originalText();
  const selectionCache = {};
  const activeSelection = computed(() =>
    extractEditorSelection(fullText, preview() ? undefined : selections().at(-1), selectionCache),
  );

  const primaryPosition = (): EditorPosition => {
    const primary = selections().at(-1);
    return primary ? primary.head : { line: 0, column: 0 };
  };

  const selectedLineSpan = (): { startLine: number; endLine: number } => {
    const primary = selections().at(-1);
    if (!primary) return { startLine: 0, endLine: 0 };
    const startLine = Math.min(primary.anchor.line, primary.head.line);
    let endLine = Math.max(primary.anchor.line, primary.head.line);
    if (endLine > startLine && primary.head.column === 0 && primary.head.line === endLine) {
      endLine -= 1;
    }
    return { startLine, endLine };
  };

  const fileNotes = computed<ReviewNote[]>(() => {
    const store = props.navigation?.store;
    const targetPath = model.target.path;
    if (!store || !isWorkspacePath(targetPath)) return [];
    return store
      .notes(model.target.sessionId)
      .filter(
        (n) =>
          n.path.bytesBase64 === targetPath.bytesBase64 &&
          n.area === undefined &&
          !n.diffTarget?.worktreePath,
      );
  });

  const decorations = computed<EditorDecoration[]>(() => {
    const out: EditorDecoration[] = [];
    const flash = flashRange();
    if (flash) {
      out.push({
        range: flash,
        lineStyle: { backgroundColor: theme().colors.raised },
        gutter: { style: { backgroundColor: theme().colors.accent } },
      });
    }
    for (const note of fileNotes()) {
      out.push({
        range: {
          start: { line: note.startLine, column: 0 },
          end: { line: note.endLine, column: 0 },
        },
        lineStyle: { backgroundColor: theme().surfaces.panel.background },
        gutter: { style: { backgroundColor: theme().colors.accent } },
      });
    }
    return out;
  });

  const applyAnchor = (anchor: WorkspaceFileAnchor | undefined) => {
    if (!anchor || !editorRef) return;
    const line = Math.max(0, anchor.line);
    const endLine = Math.max(line, anchor.endLine ?? line);
    const column = Math.max(0, anchor.column ?? 0);
    const range: EditorRange = {
      start: { line, column },
      end: { line: endLine, column },
    };
    editorRef.setSelections([{ anchor: range.start, head: range.end }]);
    editorRef.revealPosition(range.start, true);
    flashRange.set(range);
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => flashRange.set(null), 2200);
  };

  let appliedAnchor = model.selectionQuestion?.editing() ? model.anchor() : undefined;
  let pendingAnchor: WorkspaceFileAnchor | undefined = appliedAnchor ? undefined : model.anchor();

  const consumePendingAnchor = () => {
    const anchor = pendingAnchor;
    if (!anchor || !editorRef) return;
    if (preview()) return;
    pendingAnchor = undefined;
    appliedAnchor = anchor;
    applyAnchor(anchor);
  };

  effect(() => {
    const currentAnchor = model.anchor();
    if (!currentAnchor) {
      pendingAnchor = undefined;
      appliedAnchor = undefined;
      return;
    }
    if (currentAnchor === appliedAnchor) return;
    pendingAnchor = currentAnchor;
    untracked(() =>
      leaveTable(() => {
        preview.set(false);
        setTimeout(() => consumePendingAnchor(), 0);
      }),
    );
  });

  const extractExcerpt = (startLine: number, endLine: number): string => {
    const lines = fullText().split(/\r?\n/);
    return lines.slice(startLine, endLine + 1).join('\n');
  };

  const startCommentSelection = (range?: { startLine: number; endLine: number }) => {
    const span = range ?? selectedLineSpan();
    draftNote.set({ startLine: span.startLine, endLine: span.endLine });
  };

  const showPreview = (next: boolean) => {
    if (!next) return leaveTable(() => preview.set(false));
    finding.set(false);
    selections.set([]);
    preview.set(true);
  };

  const openFind = () =>
    leaveTable(async () => {
      preview.set(false);
      const raw = editorRef ? await editorRef.selectedText() : '';
      const selected = raw.trim();
      if (selected && !selected.includes('\n')) findQuery.set(selected);
      finding.set(true);
    });

  const closeFind = () => {
    finding.set(false);
    findQuery.set('');
    editorRef?.focus();
  };

  const scheduleCloseHover = () => {
    clearTimeout(hoverTimer);
    hoverTimer = setTimeout(() => {
      if (!pointerInHover) hoverCard.set(null);
    }, 180);
  };

  effect(() => {
    if (!containerFocused() || hasOpenModalSurface()) return;
    if (!model.readOnly) {
      cleanup(keymap.bind('mod+s', () => void model.save(), { when: 'always', overFocused: true }));
    }
    cleanup(keymap.bind('mod+f', () => void openFind(), { when: 'always', overFocused: true }));
    cleanup(
      keymap.bind('shift+f12', () => {
        if (props.navigation) void props.navigation.findReferences(primaryPosition());
      }),
    );
  });
  effect(() => {
    if (finding() && findFocused() && !hasOpenModalSurface())
      return keymap.bind('escape', () => closeFind(), { when: 'always' });
  });

  const buildNoteInput = (draft: FileDraftNote, comment: string) => {
    const targetPath = model.target.path;
    if (!isWorkspacePath(targetPath)) {
      throw new Error('Review notes are only supported for workspace files.');
    }
    return {
      ...(draft.editId ? { id: draft.editId } : {}),
      sessionId: model.target.sessionId,
      path: targetPath,
      pathLabel: model.target.title,
      side: 'new' as const,
      startLine: draft.startLine,
      endLine: draft.endLine,
      excerpt: extractExcerpt(draft.startLine, draft.endLine),
      comment,
    };
  };

  const statusNotice = () =>
    props.navigation ? props.navigation.store.statusMessage(model.target.sessionId) : '';

  let lastStatusNotice = '';
  effect(() => {
    const notice = statusNotice();
    if (!notice) {
      lastStatusNotice = '';
      return;
    }
    if (notice === lastStatusNotice) return;
    lastStatusNotice = notice;
    toast.show({ id: 'current-file.notice', tone: 'info', message: notice });
  });

  const readError = () => {
    const state = model.state();
    return state.kind === 'error' ? renderText(state.message) : '';
  };
  const calloutTone = () =>
    model.saveError() || readError() ? ('danger' as const) : ('warning' as const);
  const calloutMessage = () =>
    model.saveError() ||
    readError() ||
    // Coming back to a file reads it again by itself.
    (model.stale() && model.state().kind !== 'loading'
      ? tr('The workspace may have changed. Refresh for current contents.')
      : '');

  const fileAsk = () => (
    <If when={Boolean(props.onAsk && (props.canAsk ? props.canAsk() : true))}>
      <AskFileAction
        fileLabel={tabular && activeSelection() === null}
        hasSelection={activeSelection() !== null}
        onPress={() => {
          if (!props.onAsk) return;
          props.onAsk(
            buildStageFileQuote({
              fileRef: model.externalPath ?? model.target.title,
              title: model.target.title,
              isAttachment: isAttachmentFilePath(model.target.path),
              selection: activeSelection(),
              fileLabel: tr('File'),
              attachmentLabel: tr('Attachment'),
            }),
          );
        }}
      />
    </If>
  );

  return (
    <View
      ref={(node) => {
        containerNode = node ?? undefined;
      }}
      onFocusIn={() => containerFocused.set(true)}
      onFocusOut={() => containerFocused.set(false)}
      style={{ flex: 1, minHeight: 0, gap: 6 }}
    >
      <View
        style={{
          flexDirection: 'row',
          flexWrap: tabular || svg ? 'wrap' : 'nowrap',
          alignItems: 'center',
          justifyContent: 'flex-end',
          gap: 4,
        }}
      >
        <If when={tabular || svg}>
          <View style={{ flexGrow: model.externalPath ? 0 : 1, flexDirection: 'row' }}>
            <SegmentedControl
              size="sm"
              options={[
                { value: 'preview', label: tabular ? tr('Table') : tr('Preview') },
                { value: 'source', label: tr('fileViewer.source') },
              ]}
              value={preview() ? 'preview' : 'source'}
              onChange={(mode) => showPreview(mode === 'preview')}
            />
          </View>
        </If>
        <ExternalPathLabel path={model.externalPath} />
        <If when={csvAsk()} else={fileAsk()}>
          {(ask) => (
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
              {ask().toolbar()}
              {fileAsk()}
            </View>
          )}
        </If>
        <If when={model.state().kind === 'text'}>
          <RevealFile model={model} />
          <OpenExternalFile model={model} />
        </If>
        <If when={markdown}>
          <FileAction
            icon={preview() ? 'code' : 'markdown'}
            label={preview() ? tr('Show Markdown source') : tr('Show formatted Markdown')}
            onPress={() => preview.set(!preview())}
          />
        </If>
        <FileAction
          icon="search"
          label={tr('Find in file')}
          onPress={() => (finding() ? closeFind() : void openFind())}
        />
        <Popover
          placement="bottom"
          align="end"
          offset={4}
          margin={8}
          {...dropdownMotionConfig(theme(), 'bottom', 'end')}
          open={fileMenu()}
          onOpenChange={({ open }) => fileMenu.set(open)}
          popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 166 }}
          trigger={
            <Button
              emphasis="quiet"
              surface="panel"
              pressScale="icon"
              accessibilityLabel={tr('File actions')}
              tooltip={tr('File actions')}
              style={{
                width: 28,
                minHeight: 28,
                height: 28,
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="more" size={15} color={panelText().secondary} />
            </Button>
          }
        >
          <View style={{ gap: 2 }}>
            <If when={!preview()}>
              <FileAction
                iconInMenu={softWrap() ? 'check' : 'wrap'}
                label={tr('Wrap lines')}
                onPress={() => {
                  fileMenu.set(false);
                  softWrap.set(!softWrap());
                }}
              />
            </If>
            <FileAction
              iconInMenu="copy"
              label={tr('Copy file contents')}
              onPress={() => {
                fileMenu.set(false);
                props.copyAction()?.();
              }}
            />
            <FileAction
              iconInMenu="refresh"
              label={tr('Refresh current file')}
              onPress={() => {
                fileMenu.set(false);
                model.refresh();
              }}
            />
          </View>
        </Popover>
      </View>

      <If when={Boolean(calloutMessage())}>
        <InlineCallout
          tone={calloutTone()}
          message={calloutMessage()}
          action={
            model.saveError()
              ? {
                  label: tr('Discard edits'),
                  disabled: model.saving(),
                  onPress: model.discard,
                }
              : readError()
                ? {
                    label: tr('Retry'),
                    disabled: model.state().kind === 'loading',
                    onPress: inputAction(model.refresh, null),
                  }
                : {
                    label: tr('Refresh'),
                    disabled: model.state().kind === 'loading',
                    onPress: inputAction(model.refresh, null),
                  }
          }
        />
      </If>

      <If when={finding()}>
        <View
          onFocusIn={() => findFocused.set(true)}
          onFocusOut={() => findFocused.set(false)}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            padding: 4,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            backgroundColor: theme().surfaces.group.background,
          }}
        >
          <Input
            ref={(node: InputRef | null) => {
              if (!node) return;
              findFocused.set(true);
              node.focus();
              cleanup(() => findFocused.set(false));
            }}
            value={findQuery()}
            onChange={({ value }) => findQuery.set(value)}
            onSubmit={() => editorRef?.run('findNext')}
            submitBehavior="submit"
            placeholder={tr('Find in file…')}
            accessibilityLabel={tr('Find in file')}
            autoCapitalize="none"
            autoCorrect={false}
            style={{
              ...resolveReadingTextStyle(theme()),
              flex: 1,
              minWidth: 80,
              height: 28,
              paddingHorizontal: 8,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              backgroundColor: theme().surfaces.panel.background,
              color: theme().colors.text,
            }}
          />
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: theme().colors.muted,
              paddingHorizontal: 4,
            }}
          >
            {findQuery().length > 0 ? formatCount(searchResult().count) : ''}
          </Text>
          <Button
            emphasis="quiet"
            surface="panel"
            accessibilityLabel={tr('Match case')}
            selected={caseSensitive()}
            onPress={() => caseSensitive.set(!caseSensitive())}
            style={{
              ...resolveControlStyle(theme()),
              minHeight: 24,
              height: 24,
              paddingHorizontal: 6,
              paddingVertical: 0,
              backgroundColor: caseSensitive()
                ? theme().surfaces.panel.states.selected
                : 'transparent',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text
              style={{
                ...resolveCodeTextStyle(theme()),
                fontSize: FONT_SIZES.caption,
                color: panelText().secondary,
              }}
            >
              Aa
            </Text>
          </Button>
          <Button
            emphasis="quiet"
            surface="panel"
            accessibilityLabel={tr('Whole word')}
            selected={wholeWord()}
            onPress={() => wholeWord.set(!wholeWord())}
            style={{
              ...resolveControlStyle(theme()),
              minHeight: 24,
              height: 24,
              paddingHorizontal: 6,
              paddingVertical: 0,
              backgroundColor: wholeWord() ? theme().surfaces.panel.states.selected : 'transparent',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text
              style={{
                ...resolveCodeTextStyle(theme()),
                fontSize: FONT_SIZES.caption,
                color: panelText().secondary,
              }}
            >
              W
            </Text>
          </Button>
          <Button
            accessibilityLabel={tr('Previous match')}
            onPress={() => editorRef?.run('findPrevious')}
            emphasis="quiet"
            surface="panel"
            pressScale="icon"
            style={{
              ...resolveControlStyle(theme()),
              width: 24,
              minHeight: 24,
              height: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="up" size={13} color={panelText().secondary} />
          </Button>
          <Button
            accessibilityLabel={tr('Next match')}
            onPress={() => editorRef?.run('findNext')}
            emphasis="quiet"
            surface="panel"
            pressScale="icon"
            style={{
              ...resolveControlStyle(theme()),
              width: 24,
              minHeight: 24,
              height: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="down" size={13} color={panelText().secondary} />
          </Button>
          <Button
            accessibilityLabel={tr('Close find')}
            onPress={closeFind}
            emphasis="quiet"
            surface="panel"
            pressScale="icon"
            style={{
              ...resolveControlStyle(theme()),
              width: 24,
              minHeight: 24,
              height: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              alignItems: 'center',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name="close" size={13} color={panelText().muted} />
          </Button>
        </View>
      </If>

      <If when={draftNote() !== null && props.navigation !== undefined}>
        <InlineReviewComposer
          startLine={draftNote()!.startLine}
          endLine={draftNote()!.endLine}
          initialComment={draftNote()!.initialComment}
          canPrompt={props.navigation!.canPrompt}
          onSave={(comment) => {
            const cur = draftNote()!;
            props.navigation!.store.upsertNote(buildNoteInput(cur, comment));
            draftNote.set(null);
          }}
          onInsertPrompt={(comment) => {
            const cur = draftNote()!;
            const quote = reviewNoteToQuote(buildNoteInput(cur, comment));
            if (props.navigation!.deliverPrompt({ quotes: [quote] }, 'insert')) {
              if (cur.editId)
                props.navigation!.store.removeNote(model.target.sessionId, cur.editId);
              draftNote.set(null);
            }
          }}
          onSendNow={(comment) => {
            const cur = draftNote()!;
            const quote = reviewNoteToQuote(buildNoteInput(cur, comment));
            if (props.navigation!.deliverPrompt({ quotes: [quote] }, 'send')) {
              if (cur.editId)
                props.navigation!.store.removeNote(model.target.sessionId, cur.editId);
              draftNote.set(null);
            }
          }}
          onCancel={() => draftNote.set(null)}
        />
      </If>

      <If when={fileNotes().length > 0 && draftNote() === null && props.navigation !== undefined}>
        <Scroll style={{ maxHeight: 132, flexShrink: 0 }}>
          <Each of={fileNotes()} key={(n) => n.id}>
            {(note) => (
              <InlineReviewNoteCard
                note={note()}
                canPrompt={props.navigation!.canPrompt}
                onEdit={() =>
                  draftNote.set({
                    editId: note().id,
                    startLine: note().startLine,
                    endLine: note().endLine,
                    initialComment: note().comment,
                  })
                }
                onRemove={() => props.navigation!.store.removeNote(note().sessionId, note().id)}
                onSendNow={() => {
                  const quote = reviewNoteToQuote(note());
                  if (props.navigation!.deliverPrompt({ quotes: [quote] }, 'send')) {
                    props.navigation!.store.removeNote(note().sessionId, note().id);
                  }
                }}
              />
            )}
          </Each>
        </Scroll>
      </If>

      <Each of={markdown && preview() ? [model.revision()] : []} key={(revision) => revision}>
        {() => (
          <If
            when={!model.readOnly}
            else={
              <Scroll
                contentOffset={previewPlace.start()}
                onScroll={({ offset }) => previewPlace.keep(offset)}
                style={{ flex: 1, minHeight: 0 }}
              >
                <View style={{ padding: 12 }}>
                  <TextView
                    markdown={fullText()}
                    contextMenu={textViewLinkContextMenu({ canOpen: false })}
                    onContextMenuSelect={(event) => handleTextViewLinkContextMenuSelect(event)}
                    styles={{
                      root: { ...resolveReadingTextStyle(theme()), color: theme().colors.text },
                      paragraph: resolveReadingTextStyle(theme()),
                      link: { color: theme().colors.accentText },
                    }}
                  />
                </View>
              </Scroll>
            }
          >
            <MarkdownFileEditor
              renderDiagram={(source) => <MermaidView editable source={() => source} />}
              initialValue={fullText()}
              initialScrollY={previewPlace.start()?.y ?? 0}
              onScroll={({ y }) => previewPlace.keep({ x: 0, y })}
              linkColor={theme().colors.accentText}
              accessibilityLabel={tr('Markdown document')}
              styles={{
                root: { ...resolveReadingTextStyle(theme()), color: theme().colors.text },
                content: { padding: 12 },
                caret: { backgroundColor: theme().colors.text },
                nodes: { paragraph: resolveReadingTextStyle(theme()) },
              }}
              previewStyles={chatMarkdownStyles({
                reading: resolveReadingTextStyle(theme()),
                color: theme().colors.text,
              })}
              style={{ flex: 1, minHeight: 0 }}
              onChange={({ value }) => model.edit(value)}
              onSave={() => void model.save()}
              onFind={() => void openFind()}
            />
          </If>
        )}
      </Each>
      <If when={svg && preview()}>
        <SvgPreview
          source={fullText}
          title={model.target.title}
          onOpenSource={() => showPreview(false)}
        />
      </If>
      <If when={tabular && preview()}>
        <CsvTableView
          model={model}
          view={props.view}
          ask={props.tableAsk!}
          register={(ask) => {
            csvAsk.set(ask);
            return () => {
              if (csvAsk() === ask) csvAsk.set(null);
            };
          }}
          onOpenSource={() => showPreview(false)}
        />
      </If>
      <If when={!preview()}>
        <ContextMenu
          offset={4}
          margin={8}
          {...dropdownMotionConfig(theme())}
          style={{ flex: 1, minHeight: 0 }}
          popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 188 }}
          trigger={
            <View
              style={{
                flex: 1,
                minHeight: 0,
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                overflow: 'hidden',
                backgroundColor: theme().surfaces.group.background,
              }}
            >
              <Editor
                ref={(node) => {
                  editorRef = node;
                  const start = sourcePlace.start();
                  if (pendingAnchor) consumePendingAnchor();
                  else if (start) node?.setScrollOffset(start);
                  cleanup(() => {
                    if (editorRef === node) editorRef = undefined;
                  });
                }}
                readOnly={model.readOnly}
                value={editorValue(fullText())}
                onChange={({ value }) => {
                  if (model.readOnly) return;
                  model.edit(
                    value === originalValue()
                      ? originalText()
                      : sourceLineEndings(fullText(), value),
                  );
                }}
                onBlur={() => {
                  if (!model.readOnly) void model.save();
                }}
                language={model.target.title}
                lineNumbers
                folding
                softWrap={softWrap()}
                scrollBeyondLastLine={false}
                fontSize={resolveCodeTextStyle(theme()).fontSize}
                lineHeight={resolveCodeTextStyle(theme()).lineHeight}
                decorations={decorations()}
                search={{
                  query: finding() ? findQuery() : '',
                  caseSensitive: caseSensitive(),
                  wholeWord: wholeWord(),
                }}
                accessibilityLabel={tr('Captured file text')}
                onScroll={({ offset }) => sourcePlace.keep(offset)}
                onSelectionChange={({ selections: next }) => selections.set(next)}
                onSearchChange={({ result }) => searchResult.set(result)}
                onFindWithSelection={({ query }) => {
                  findQuery.set(query);
                  finding.set(true);
                }}
                onLineNumberPress={({ line }) => {
                  if (props.navigation && !model.dirty())
                    startCommentSelection({ startLine: line, endLine: line });
                }}
                onDefinitionRequest={async (event) => {
                  if (!props.navigation || model.dirty()) return;
                  if (event.trigger === 'hover') {
                    const res = await props.navigation.checkDefinition(event.position);
                    if (res && res.locations.length > 0) {
                      editorRef?.presentDefinitionLink(event.id, res.originRange ?? event.range);
                    }
                  } else {
                    hoverCard.set(null);
                    await props.navigation.goToDefinition(event.position);
                  }
                }}
                onHover={async (event) => {
                  if (!props.navigation || platform.idiom === 'terminal') return;
                  clearTimeout(hoverTimer);
                  const seq = ++hoverSeq;
                  const info = await props.navigation.hover(event.position);
                  if (seq !== hoverSeq) return;
                  if (!info) {
                    hoverCard.set(null);
                    return;
                  }
                  hoverCard.set({
                    anchor: event.pageBounds,
                    position: event.position,
                    symbol: info.symbol,
                    backendLabel:
                      info.backend.kind === 'lsp' ? info.backend.server : tr('Indexed fallback'),
                    markdown: info.markdown,
                  });
                }}
                onHoverEnd={() => {
                  hoverSeq += 1;
                  scheduleCloseHover();
                }}
                style={{ flex: 1, minHeight: 0 }}
              />
            </View>
          }
        >
          <If when={props.navigation !== undefined && !model.dirty()}>
            <MenuItem
              onSelect={() => void props.navigation!.goToDefinition(primaryPosition())}
              style={{
                ...resolveMenuRowStyle(theme()),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
            >
              <Icon name="arrow" size={14} color={floatingText().accent} />
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  flex: 1,
                  color: floatingText().text,
                }}
              >
                {tr('Go to definition')}
              </Text>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: floatingText().muted }}>
                F12
              </Text>
            </MenuItem>
            <MenuItem
              onSelect={() => void props.navigation!.findReferences(primaryPosition())}
              style={{
                ...resolveMenuRowStyle(theme()),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
            >
              <Icon name="symbol" size={14} color={floatingText().secondary} />
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  flex: 1,
                  color: floatingText().text,
                }}
              >
                {tr('Find references')}
              </Text>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: floatingText().muted }}>
                {keymap.label('shift+f12')}
              </Text>
            </MenuItem>
            <MenuItem
              onSelect={() => startCommentSelection()}
              style={{
                ...resolveMenuRowStyle(theme()),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
            >
              <Icon name="plus" size={14} color={floatingText().accent} />
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  flex: 1,
                  color: floatingText().text,
                }}
              >
                {tr('Add review note')}
              </Text>
            </MenuItem>
          </If>
          <MenuItem
            onSelect={() => {
              void (async () => {
                const selected = editorRef ? await editorRef.selectedText() : '';
                await Clipboard.writeText(selected || fullText());
              })();
            }}
            style={{
              ...resolveMenuRowStyle(theme()),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
            }}
            hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
            focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
          >
            <Icon name="copy" size={14} color={floatingText().secondary} />
            <Text
              style={{ ...resolveSecondaryTextStyle(theme()), flex: 1, color: floatingText().text }}
            >
              {tr('Copy captured file')}
            </Text>
          </MenuItem>
        </ContextMenu>
      </If>

      <AnimatedOverlay
        open={hoverCard() !== null && props.navigation !== undefined}
        anchor={shownHover()?.anchor}
        placement="top"
        align="start"
        offset={6}
        margin={8}
        onPressOutside={() => hoverCard.set(null)}
        onCancel={() => hoverCard.set(null)}
        onClosed={() => {
          if (hoverCard() === null) lastHover.set(null);
        }}
      >
        <If when={shownHover() !== null && props.navigation !== undefined}>
          <View
            onMouseEnter={() => {
              pointerInHover = true;
              clearTimeout(hoverTimer);
            }}
            onMouseLeave={() => {
              pointerInHover = false;
              scheduleCloseHover();
            }}
            style={{
              ...resolveFloatingSurfaceStyle(theme()),
              maxWidth: 420,
              padding: 8,
              gap: 6,
              backgroundColor: theme().surfaces.group.background,
            }}
          >
            <Scroll style={{ maxHeight: 180 }}>
              <TextView
                markdown={shownHover()!.markdown}
                contextMenu={textViewLinkContextMenu({ canOpen: false })}
                onContextMenuSelect={(event) => handleTextViewLinkContextMenuSelect(event)}
                styles={{
                  root: { ...resolveSecondaryTextStyle(theme()), color: theme().colors.text },
                  paragraph: resolveSecondaryTextStyle(theme()),
                  link: { color: theme().colors.accentText },
                  code: {
                    color: theme().colors.text,
                    backgroundColor: theme().colors.raised,
                    borderRadius: resolveThemeNominalRadius(theme(), 4),
                  },
                }}
              />
            </Scroll>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                borderTopWidth: 1,
                borderTopColor: theme().colors.lineSoft,
                paddingTop: 6,
              }}
            >
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  flex: 1,
                  color: theme().colors.muted,
                }}
              >
                {shownHover()!.backendLabel}
              </Text>
              <Button
                onPress={() => {
                  const pos = shownHover()!.position;
                  hoverCard.set(null);
                  void props.navigation!.goToDefinition(pos);
                }}
                emphasis="default"
                surface="floating"
                style={{
                  ...resolveControlStyle(theme()),
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                }}
                focusStyle={resolveControlFocusStyle(theme())}
              >
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: floatingBtnFg() }}>
                  {tr('Definition')}
                </Text>
              </Button>
              <Button
                onPress={() => {
                  const pos = shownHover()!.position;
                  hoverCard.set(null);
                  void props.navigation!.findReferences(pos);
                }}
                emphasis="default"
                surface="floating"
                style={{
                  ...resolveControlStyle(theme()),
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                }}
                focusStyle={resolveControlFocusStyle(theme())}
              >
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: floatingBtnFg() }}>
                  {tr('References')}
                </Text>
              </Button>
            </View>
          </View>
        </If>
      </AnimatedOverlay>
    </View>
  );
}

function RetryCurrentFile(props: { model: CurrentFileModel }) {
  const theme = () => useResolvedTheme();
  const groupText = () => resolveInteractiveSurfaceTextColors(theme(), 'group');
  return (
    <Button
      accessibilityLabel={tr('Retry current file')}
      disabled={props.model.state().kind === 'loading'}
      onPress={inputAction(props.model.refresh, null)}
      emphasis="default"
      surface="panel"
      fill={theme().surfaces.group.background}
      style={{
        ...resolveControlStyle(theme()),
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        backgroundColor: theme().surfaces.group.background,
      }}
      focusStyle={resolveControlFocusStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <Icon name="refresh" color={groupText().secondary} />
      <Text style={{ ...resolveSecondaryTextStyle(theme()), color: groupText().secondary }}>
        {tr('Retry')}
      </Text>
    </Button>
  );
}

function CapturedFileStatus(props: { model: CurrentFileModel }) {
  const theme = () => useResolvedTheme();
  const model = props.model;
  const readError = () => {
    const state = model.state();
    return state.kind === 'error' ? renderText(state.message) : '';
  };
  return (
    <If when={Boolean(readError()) || model.stale() || model.state().kind === 'loading'}>
      <If
        when={Boolean(readError())}
        else={
          <If
            when={model.stale()}
            else={
              <InlineCallout
                tone="info"
                message={tr('Reading current file…')}
                style={{ marginBottom: 6 }}
              />
            }
          >
            <InlineCallout
              tone="warning"
              message={tr('The workspace may have changed. Refresh for current contents.')}
              action={{ label: tr('Refresh'), onPress: inputAction(model.refresh, null) }}
              style={{ marginBottom: 6 }}
            />
          </If>
        }
      >
        <InlineCallout
          tone="danger"
          message={readError()}
          action={{ label: tr('Retry'), onPress: inputAction(model.refresh, null) }}
          style={{ marginBottom: 6 }}
        />
      </If>
    </If>
  );
}

function FileImage(props: {
  model: CurrentFileModel;
  view: Extract<FileView, { kind: 'image' }>;
  openImageViewer: OpenImageViewer;
}) {
  const theme = () => useResolvedTheme();
  const error = createText();
  const dimensions = signal<{ width: number; height: number } | null>(null);
  const viewportHeight = signal(0);
  const footerHeight = signal(0);
  let mounted = true;
  cleanup(() => {
    mounted = false;
  });
  return (
    <If
      when={!error()}
      else={
        <RegionEmptyError
          tone="danger"
          icon="image"
          title={error()}
          retry={inputAction(() => {
            error.set('');
            props.model.refresh();
          }, null)}
          retryLabel={tr('Retry image')}
        />
      }
    >
      <Scroll
        onLayout={({ bounds: frame }) => viewportHeight.set(frame.size.height)}
        style={{ flex: 1, minHeight: 0 }}
      >
        <CapturedFileStatus model={props.model} />
        <View
          style={{ height: Math.max(0, viewportHeight() - footerHeight() - 8), marginBottom: 8 }}
        >
          <PreviewImageCanvas
            uri={props.view.uri}
            title={tr('Captured workspace image')}
            onLoad={(value) => {
              if (mounted) dimensions.set(value);
            }}
            onError={(message) => {
              if (mounted) error.set(message);
            }}
          />
        </View>
        <View
          onLayout={({ bounds: frame }) => footerHeight.set(frame.size.height)}
          style={{ gap: 8 }}
        >
          <If when={dimensions()}>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  flex: 1,
                  color: theme().colors.muted,
                }}
              >
                {tr('{width} × {height} · Captured image', {
                  width: String(dimensions()!.width),
                  height: String(dimensions()!.height),
                })}
              </Text>
              <ImageViewerButton
                open={props.openImageViewer}
                image={{
                  uri: props.view.uri,
                  ...dimensions()!,
                  title: props.model.target.title,
                  actions: {
                    reveal: props.model.reveal,
                    openInDefaultApp: props.model.openInDefaultApp,
                  },
                }}
              />
            </View>
          </If>
        </View>
      </Scroll>
    </If>
  );
}
