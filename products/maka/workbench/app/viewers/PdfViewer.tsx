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
  type InputRef,
  type JSX,
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  WebView,
  type WebViewRef,
} from 'nsh';
import { WorkbenchInput as Input } from '../WorkbenchInput';
import { InlineCallout } from '../Feedback';
import type { FileView } from '../host';
import { Icon } from '../Icon';
import type { FileActions } from '../fileActions';
import { fileActionItems, revealLabel, runFileAction } from '../FileActionMenu';
import { tr } from '../locale';
import { hasOpenModalSurface } from '../ModalDialog';
import { formatCount } from '../numberFormat';
import { renderText, type UiText } from '../text';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookRadius,
  resolveButtonRecipe,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveSelectedRowStyle,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  buildWebPdfShellHtml,
  createPdfRangeBridge,
  formatByteSize,
  parsePdfHeaderVersion,
  parseViewerInboundMessage,
  type PdfRangeBridge,
  type PdfRangeReader,
  type PdfViewerErrorCode,
  type PdfZoomMode,
} from './pdfTransport';
import { createPdfAsk } from './PdfSelectionAsk';
import type { SelectionAsk } from './SelectionAsk';

export type PdfFileView = Extract<FileView, { kind: 'pdf' }>;

export type PdfViewerModelState =
  | { kind: 'error'; message: UiText }
  | { kind: 'loading' }
  | { kind: string };

export type PdfViewerModel = FileActions & {
  target: { title: string };
  externalPath?: string;
  state?: () => PdfViewerModelState;
  stale(): boolean;
  refresh(): void;
  readRange?: PdfRangeReader;
  pdfViewerUrl?: () => Promise<string>;
  pdfViewerOrigin?: () => Promise<string>;
};

type ZoomMode = PdfZoomMode;

type ViewerErrorState = {
  code: PdfViewerErrorCode;
  message: string;
};

type WebViewSource =
  | { kind: 'loading' }
  | { kind: 'unavailable' }
  | { kind: 'src'; url: string }
  | { kind: 'html'; html: string }
  | { kind: 'error'; message: string };

function readModelError(model: PdfViewerModel): string {
  const state = model.state?.();
  return state && state.kind === 'error' && 'message' in state ? renderText(state.message) : '';
}

const ZOOM_STEPS = [0.25, 0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0];

function stepZoom(current: number, direction: 'in' | 'out'): number {
  if (direction === 'in') {
    for (const step of ZOOM_STEPS) {
      if (step > current + 0.02) return step;
    }
    return ZOOM_STEPS[ZOOM_STEPS.length - 1];
  }
  for (let i = ZOOM_STEPS.length - 1; i >= 0; i -= 1) {
    if (ZOOM_STEPS[i] < current - 0.02) return ZOOM_STEPS[i];
  }
  return ZOOM_STEPS[0];
}

function ToolbarIconButton(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  disabled?: boolean;
  active?: boolean;
  onPress: () => void;
}) {
  const theme = () => useResolvedTheme();
  return (
    <Button
      emphasis="quiet"
      selected={props.active}
      accessibilityLabel={props.label}
      tooltip={<Tooltip content={props.label} />}
      disabled={props.disabled}
      style={{
        width: 26,
        height: 26,
        minHeight: 26,
        paddingHorizontal: 0,
        paddingVertical: 0,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 6),
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: props.active
          ? resolveSelectedRowStyle(theme(), 'panel').backgroundColor
          : 'transparent',
      }}
      focusStyle={resolveFocusRingStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
      onPress={props.onPress}
    >
      <Icon
        name={props.icon}
        size={14}
        color={
          props.disabled
            ? theme().surfaces.panel.foregrounds.muted
            : props.active
              ? theme().surfaces.panel.foregrounds.accentText
              : resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor
        }
      />
    </Button>
  );
}

function ExternalPathLabel(props: { path?: string }) {
  if (!props.path) return null;
  const theme = () => useResolvedTheme();
  const fullPath = props.path;
  return (
    <Text
      tooltip={<Tooltip content={fullPath} />}
      style={{
        fontFamily: 'monospace',
        fontSize: FONT_SIZES.caption,
        lineHeight: theme().terminal ? 16 : 20,
        color: theme().surfaces.panel.foregrounds.muted,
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

function PdfFileActions(props: { model: PdfViewerModel }) {
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  return (
    <Each of={fileActionItems(props.model)} key={(item) => item.id}>
      {(item) => (
        <Button
          emphasis="default"
          accessibilityLabel={item().label}
          style={[
            resolveControlStyle(theme(), { touch: isTouch() }),
            { paddingHorizontal: 10, paddingVertical: 5 },
          ]}
          focusStyle={resolveControlFocusStyle(theme())}
          onPress={() => item().onSelect()}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: theme().terminal ? 16 : 20,
              color: theme().surfaces.panel.foregrounds.text,
            }}
          >
            {item().label}
          </Text>
        </Button>
      )}
    </Each>
  );
}

function PdfSummaryCard(props: {
  model: PdfViewerModel;
  pdf: () => PdfFileView;
  reason: 'terminal' | 'unavailable';
}) {
  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const versionLabel = () => {
    const ver = parsePdfHeaderVersion(props.pdf().initialChunkBase64);
    return ver ? `PDF ${ver}` : 'PDF';
  };
  const sizeLabel = () => {
    const total = props.pdf().totalBytes;
    return `${formatByteSize(total)} (${formatCount(total)} bytes)`;
  };
  const readError = () => readModelError(props.model);
  return (
    <Scroll accessibilityLabel={tr('PDF document summary')} style={{ flex: 1, minHeight: 0 }}>
      <View style={{ padding: 16, gap: 12 }}>
        <If when={Boolean(readError())}>
          <InlineCallout
            tone="danger"
            message={readError()}
            action={{ label: tr('Retry'), onPress: () => props.model.refresh() }}
          />
        </If>
        <View
          style={{
            borderWidth: 1,
            borderColor: theme().colors.line,
            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
            backgroundColor: theme().surfaces.inline.background,
            padding: 14,
            gap: 10,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Icon name="file" size={16} color={theme().surfaces.inline.foregrounds.accentText} />
            <Text
              style={{
                ...bodyStyle(),
                color: theme().surfaces.inline.foregrounds.text,
                fontWeight: FONT_WEIGHTS.medium,
                flex: 1,
                minWidth: 0,
              }}
            >
              {props.model.target.title}
            </Text>
          </View>
          <View style={{ gap: 4 }}>
            <Text
              style={{ ...captionStyle(), color: theme().surfaces.inline.foregrounds.secondary }}
            >
              {tr('Format: {format}', { format: versionLabel() })}
            </Text>
            <Text
              style={{ ...captionStyle(), color: theme().surfaces.inline.foregrounds.secondary }}
            >
              {tr('Size: {size}', { size: sizeLabel() })}
            </Text>
            <If when={Boolean(props.model.externalPath)}>
              <View style={{ flexDirection: 'row' }}>
                <ExternalPathLabel path={props.model.externalPath} />
              </View>
            </If>
          </View>
          <Text style={{ ...bodyStyle(), color: theme().surfaces.inline.foregrounds.muted }}>
            {props.reason === 'terminal'
              ? tr(
                  'Graphical PDF preview is unavailable in terminal mode. Open this file in Maka Desktop, Web, or an external PDF viewer.',
                )
              : tr('PDF preview runtime is unavailable in this environment.')}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <If when={props.reason === 'terminal'}>
              <Button
                emphasis="default"
                accessibilityLabel={tr('Reload PDF')}
                style={[
                  resolveControlStyle(theme(), { touch: isTouch() }),
                  { paddingHorizontal: 10, paddingVertical: 5 },
                ]}
                focusStyle={resolveControlFocusStyle(theme())}
                onPress={() => props.model.refresh()}
              >
                <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.text }}>
                  {tr('Reload')}
                </Text>
              </Button>
            </If>
            <PdfFileActions model={props.model} />
          </View>
        </View>
      </View>
    </Scroll>
  );
}

function errorCopy(error: ViewerErrorState): {
  icon: Parameters<typeof Icon>[0]['name'];
  text: string;
} {
  switch (error.code) {
    case 'password':
      return {
        icon: 'lock',
        text: tr('This PDF is password-protected and cannot be previewed inline.'),
      };
    case 'version_mismatch':
      return {
        icon: 'refresh',
        text: tr('This PDF changed on disk while loading. Reload to view the latest version.'),
      };
    case 'invalid':
      return {
        icon: 'file',
        text: error.message || tr('This file is not a valid PDF document or appears corrupted.'),
      };
    default:
      return {
        icon: 'file',
        text: error.message || tr('Could not render this PDF document.'),
      };
  }
}

export function PdfViewer(props: {
  model: PdfViewerModel;
  pdf: () => PdfFileView;
  ask: SelectionAsk;
  askButton?: JSX.Element;
}) {
  if (platform.idiom === 'terminal') {
    return <PdfSummaryCard model={props.model} pdf={props.pdf} reason="terminal" />;
  }

  const model = props.model;
  const source = signal<WebViewSource>({ kind: 'loading' });
  const webReady = signal(false);
  const loadingDoc = signal(true);
  const pageCount = signal(0);
  const currentPage = signal(1);
  const pageDraft = signal('1');
  const scale = signal(1.0);
  const zoomMode = signal<ZoomMode>('fit-width');
  const viewerError = signal<ViewerErrorState | null>(null);
  const versionMismatch = signal(false);
  const containerFocused = signal(false);

  const finding = signal(false);
  const searchQuery = signal('');
  const searchMatchIndex = signal(0);
  const searchMatchCount = signal(0);
  const searching = signal(false);

  let mounted = true;
  let webViewRef: WebViewRef | undefined;
  let findInputRef: InputRef | undefined;
  let activeDocId = 0;
  let sourceGeneration = 0;
  let openedPdf: PdfFileView | null = null;
  let activeBridge: PdfRangeBridge | null = null;
  let searchTimer: ReturnType<typeof setTimeout> | undefined;

  const postToViewer = (payload: unknown) => {
    if (!mounted || !webViewRef) return;
    webViewRef.postMessage(JSON.stringify(payload));
  };

  const ask = createPdfAsk(
    props.ask,
    () =>
      viewerError() ||
      versionMismatch() ||
      source().kind === 'error' ||
      source().kind === 'unavailable'
        ? null
        : props.pdf(),
    postToViewer,
    () => webViewRef?.focus(),
  );

  const theme = () => useResolvedTheme();
  const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 24,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  const currentThemePalette = () => {
    const t = theme();
    return {
      background: t.surfaces.panel.background,
      surface: t.surfaces.group.background,
      text: t.surfaces.panel.foregrounds.text,
      muted: t.surfaces.panel.foregrounds.muted,
      border: t.colors.line,
      accent: t.colors.accent,
      isDark: t.dark,
    };
  };

  const disposeBridge = () => {
    const prev = activeBridge;
    activeBridge = null;
    prev?.dispose();
  };

  const cancelSearchTimer = () => {
    if (searchTimer !== undefined) {
      clearTimeout(searchTimer);
      searchTimer = undefined;
    }
  };

  const closeSearch = () => {
    cancelSearchTimer();
    finding.set(false);
    searchQuery.set('');
    searchMatchIndex.set(0);
    searchMatchCount.set(0);
    searching.set(false);
    postToViewer({ type: 'search_clear' });
  };

  cleanup(() => {
    mounted = false;
    cancelSearchTimer();
    disposeBridge();
    try {
      webViewRef?.postMessage(JSON.stringify({ type: 'dispose' }));
    } catch {
      // WebView may already be tearing down.
    }
    webViewRef = undefined;
  });

  const resolveSource = () => {
    const gen = (sourceGeneration += 1);
    source.set({ kind: 'loading' });
    void (async () => {
      try {
        const available = await WebView.available();
        if (!mounted || gen !== sourceGeneration) return;
        if (!available) {
          loadingDoc.set(false);
          source.set({ kind: 'unavailable' });
          return;
        }
        if (platform.os === 'web') {
          const origin = await model.pdfViewerOrigin?.();
          if (!mounted || gen !== sourceGeneration) return;
          if (!origin) {
            source.set({
              kind: 'error',
              message: tr('PDF preview runtime is unavailable in this environment.'),
            });
            return;
          }
          source.set({ kind: 'html', html: buildWebPdfShellHtml(origin) });
        } else {
          const url = await model.pdfViewerUrl?.();
          if (!mounted || gen !== sourceGeneration) return;
          if (!url) {
            source.set({
              kind: 'error',
              message: tr('PDF preview runtime is unavailable in this environment.'),
            });
            return;
          }
          source.set({ kind: 'src', url });
        }
      } catch (reason) {
        if (!mounted || gen !== sourceGeneration) return;
        source.set({
          kind: 'error',
          message:
            reason instanceof Error && reason.message
              ? reason.message
              : tr('Could not initialize the PDF viewer.'),
        });
      }
    })();
  };

  resolveSource();

  const reloadViewer = () => {
    const hadError = activeError() !== null;
    viewerError.set(null);
    versionMismatch.set(false);
    if (source().kind === 'error') {
      loadingDoc.set(true);
      resolveSource();
    } else if (hadError) {
      loadingDoc.set(true);
    }
    model.refresh();
  };

  effect(() => {
    if (model.state?.().kind === 'error') {
      loadingDoc.set(false);
    }
  });

  effect(() => {
    const ready = webReady();
    const pdf = props.pdf();
    if (!ready) {
      openedPdf = null;
      return;
    }
    if (openedPdf === pdf || (model.state && model.state() !== pdf)) return;
    openedPdf = pdf;

    disposeBridge();
    activeDocId += 1;
    const docId = activeDocId;

    loadingDoc.set(true);
    viewerError.set(null);
    versionMismatch.set(false);
    pageCount.set(0);
    currentPage.set(1);
    pageDraft.set('1');
    searchMatchIndex.set(0);
    searchMatchCount.set(0);
    searching.set(false);

    if (pdf.totalBytes <= 0) {
      loadingDoc.set(false);
      viewerError.set({
        code: 'invalid',
        message: tr('This PDF file is empty.'),
      });
      return;
    }

    const reader = model.readRange;
    if (reader) {
      activeBridge = createPdfRangeBridge({
        docId,
        version: pdf.version,
        totalBytes: pdf.totalBytes,
        initialChunkBase64: pdf.initialChunkBase64,
        readRange: reader,
        postReply: (reply) => postToViewer(reply),
        onVersionMismatch: () => {
          if (!mounted || docId !== activeDocId) return;
          versionMismatch.set(true);
        },
      });
    }

    postToViewer({
      type: 'open',
      docId,
      totalBytes: pdf.totalBytes,
      initialChunkBase64: pdf.initialChunkBase64,
      theme: untracked(currentThemePalette),
    });
  });

  effect(() => {
    const palette = currentThemePalette();
    if (!webReady()) return;
    postToViewer({ type: 'theme', palette });
  });

  const openFind = () => {
    finding.set(true);
    requestAnimationFrame(() => findInputRef?.focus());
  };

  effect(() => {
    if (!containerFocused() || hasOpenModalSurface()) return;
    return keymap.bind(
      'mod+f',
      () => {
        if (canNavigate()) openFind();
      },
      { when: 'always', overFocused: true },
    );
  });

  effect(() => {
    if (finding() && !hasOpenModalSurface()) {
      return keymap.bind('escape', () => closeSearch(), { when: 'always' });
    }
  });

  const handleMessage = (raw: string) => {
    if (!mounted) return;
    const parsed = parseViewerInboundMessage(raw);
    if (!parsed) return;
    switch (parsed.type) {
      case 'ready':
        webReady.set(true);
        return;
      case 'open_find':
        if (canNavigate()) openFind();
        return;
      case 'range_request':
        if (parsed.docId === activeDocId && activeBridge) {
          void activeBridge.handleRangeRequest(parsed);
        }
        return;
      case 'selection_start':
      case 'selection':
      case 'blocked':
      case 'clear':
      case 'dock':
      case 'open_ask':
        ask.handle(parsed);
        return;
      case 'loaded':
        if (parsed.docId !== activeDocId || !loadingDoc() || viewerError()) return;
        if (!openedPdf || openedPdf !== props.pdf()) return;
        ask.loaded(parsed.docId, openedPdf, parsed.pageCount);
        loadingDoc.set(false);
        viewerError.set(null);
        pageCount.set(parsed.pageCount);
        currentPage.set(parsed.currentPage);
        pageDraft.set(String(parsed.currentPage));
        scale.set(parsed.scale);
        zoomMode.set(parsed.zoomMode);
        return;
      case 'page_change':
        if (parsed.docId !== activeDocId || parsed.pageCount !== pageCount()) return;
        currentPage.set(parsed.currentPage);
        pageDraft.set(String(parsed.currentPage));
        return;
      case 'scale_change':
        if (parsed.docId !== activeDocId) return;
        scale.set(parsed.scale);
        zoomMode.set(parsed.zoomMode);
        return;
      case 'search_state':
        if (parsed.docId !== activeDocId || parsed.query !== searchQuery().trim()) return;
        searchMatchIndex.set(parsed.matchIndex);
        searchMatchCount.set(parsed.matchCount);
        searching.set(parsed.searching);
        return;
      case 'error':
        if (parsed.docId !== activeDocId) return;
        loadingDoc.set(false);
        if (parsed.code === 'version_mismatch') {
          versionMismatch.set(true);
        }
        viewerError.set({ code: parsed.code, message: parsed.message });
        return;
    }
  };

  const goToPage = (target: number) => {
    const total = pageCount();
    if (total <= 0) return;
    const clamped = Math.max(1, Math.min(total, Math.floor(target)));
    currentPage.set(clamped);
    pageDraft.set(String(clamped));
    postToViewer({ type: 'goto_page', page: clamped });
  };

  const commitPageDraft = () => {
    const parsed = Number.parseInt(pageDraft().trim(), 10);
    if (Number.isFinite(parsed) && parsed >= 1) {
      goToPage(parsed);
    } else {
      pageDraft.set(String(currentPage()));
    }
  };

  const applyZoom = (mode: ZoomMode, nextScale?: number) => {
    zoomMode.set(mode);
    if (nextScale !== undefined) scale.set(nextScale);
    postToViewer({ type: 'zoom', mode, scale: nextScale });
  };

  const scheduleSearch = (next: string) => {
    searchQuery.set(next);
    searchMatchIndex.set(0);
    searchMatchCount.set(0);
    searching.set(Boolean(next.trim()));
    cancelSearchTimer();
    searchTimer = setTimeout(() => {
      searchTimer = undefined;
      if (!mounted) return;
      postToViewer({ type: 'search', query: next });
    }, 180);
  };

  const toggleSearch = () => {
    if (finding()) {
      closeSearch();
    } else {
      openFind();
    }
  };

  const canNavigate = () => pageCount() > 0 && !viewerError();
  const modelReadError = () => readModelError(model);
  const modelLoading = () => model.state?.().kind === 'loading';
  const zoomPercent = () => `${Math.round(scale() * 100)}%`;
  const searchSummary = () => {
    if (!searchQuery().trim()) return '';
    if (searching()) return tr('Searching…');
    if (searchMatchCount() === 0) return tr('No matches');
    return `${formatCount(searchMatchIndex())} / ${formatCount(searchMatchCount())}`;
  };

  const activeError = () => {
    if (props.pdf().totalBytes <= 0) {
      return { code: 'invalid' as const, message: tr('This PDF file is empty.') };
    }
    const err = viewerError();
    if (err) return err;
    const src = source();
    if (src.kind === 'error') {
      return { code: 'load_failed' as const, message: src.message };
    }
    return null;
  };

  const handleWebViewError = ({ code, message }: { code?: string; message?: string }) => {
    if (!mounted) return;
    loadingDoc.set(false);
    if (code === 'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM') {
      viewerError.set(null);
      source.set({ kind: 'unavailable' });
      return;
    }
    viewerError.set({
      code: 'load_failed',
      message: message || tr('Could not load the PDF viewer.'),
    });
  };

  return (
    <If
      when={source().kind === 'unavailable'}
      else={
        <View
          onFocusIn={() => containerFocused.set(true)}
          onFocusOut={() => containerFocused.set(false)}
          onMouseUp={(event) => {
            if (event.button === 'left') ask.finishSelection();
          }}
          style={{ flex: 1, minHeight: 0, gap: 6 }}
        >
          <If when={Boolean(model.externalPath)}>
            <View style={{ flexDirection: 'row', alignItems: 'center' }}>
              <ExternalPathLabel path={model.externalPath} />
            </View>
          </If>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingBottom: 4,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
              flexWrap: 'wrap',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
              <ToolbarIconButton
                icon="up"
                label={tr('Previous page')}
                disabled={!canNavigate() || currentPage() <= 1}
                onPress={() => goToPage(currentPage() - 1)}
              />
              <Input
                accessibilityLabel={tr('Current page number')}
                value={pageDraft()}
                onChange={({ value }) => pageDraft.set(value)}
                onSubmit={commitPageDraft}
                onBlur={commitPageDraft}
                style={{
                  width: 44,
                  height: 24,
                  paddingHorizontal: 6,
                  borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 5),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                  backgroundColor: theme().surfaces.group.background,
                  color: theme().surfaces.group.foregrounds.text,
                  fontSize: FONT_SIZES.caption,
                  textAlign: 'center',
                }}
              />
              <Text
                style={{
                  ...captionStyle(),
                  color: theme().surfaces.panel.foregrounds.muted,
                  paddingHorizontal: 2,
                }}
              >
                {pageCount() > 0 ? `/ ${formatCount(pageCount())}` : '/ —'}
              </Text>
              <ToolbarIconButton
                icon="down"
                label={tr('Next page')}
                disabled={!canNavigate() || currentPage() >= pageCount()}
                onPress={() => goToPage(currentPage() + 1)}
              />
            </View>

            <View
              style={{
                width: theme().geometry.lineWidth,
                height: 16,
                backgroundColor: theme().colors.lineSoft,
                marginHorizontal: 4,
              }}
            />

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
              <ToolbarIconButton
                icon="minus"
                label={tr('Zoom out')}
                disabled={!canNavigate() || scale() <= ZOOM_STEPS[0]}
                onPress={() => applyZoom('custom', stepZoom(scale(), 'out'))}
              />
              <Button
                emphasis="quiet"
                selected={zoomMode() === 'fit-width'}
                accessibilityLabel={tr('Fit to width')}
                tooltip={<Tooltip content={tr('Fit to width')} />}
                disabled={!canNavigate()}
                style={{
                  height: 24,
                  minHeight: 24,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 5),
                  alignItems: 'center',
                  justifyContent: 'center',
                  backgroundColor:
                    zoomMode() === 'fit-width'
                      ? resolveSelectedRowStyle(theme(), 'panel').backgroundColor
                      : 'transparent',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
                onPress={() => applyZoom('fit-width')}
              >
                <Text
                  style={{
                    ...captionStyle(),
                    color:
                      zoomMode() === 'fit-width'
                        ? theme().surfaces.panel.foregrounds.accentText
                        : theme().surfaces.panel.foregrounds.secondary,
                  }}
                >
                  {zoomMode() === 'fit-width' ? tr('Fit width') : zoomPercent()}
                </Text>
              </Button>
              <ToolbarIconButton
                icon="plus"
                label={tr('Zoom in')}
                disabled={!canNavigate() || scale() >= ZOOM_STEPS[ZOOM_STEPS.length - 1]}
                onPress={() => applyZoom('custom', stepZoom(scale(), 'in'))}
              />
              <Button
                emphasis="quiet"
                accessibilityLabel={tr('Actual size')}
                tooltip={<Tooltip content={tr('Actual size (100%)')} />}
                disabled={!canNavigate()}
                style={{
                  height: 24,
                  minHeight: 24,
                  paddingHorizontal: 6,
                  paddingVertical: 0,
                  borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 5),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
                onPress={() => applyZoom('custom', 1.0)}
              >
                <Text
                  style={{
                    ...captionStyle(),
                    color: theme().surfaces.panel.foregrounds.secondary,
                  }}
                >
                  100%
                </Text>
              </Button>
            </View>

            {ask.toolbar()}

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <Text
                style={{
                  ...captionStyle(),
                  color: theme().surfaces.panel.foregrounds.muted,
                  paddingRight: 4,
                }}
              >
                {formatByteSize(props.pdf().totalBytes)}
              </Text>
              {props.askButton}
              <ToolbarIconButton
                icon="search"
                label={tr('Find in PDF')}
                disabled={!canNavigate()}
                active={finding()}
                onPress={toggleSearch}
              />
              <If when={Boolean(model.reveal)}>
                <ToolbarIconButton
                  icon="folder"
                  label={revealLabel()}
                  onPress={() => void runFileAction('reveal', model.reveal!)}
                />
              </If>
              <If when={Boolean(model.openInDefaultApp)}>
                <ToolbarIconButton
                  icon="expand"
                  label={tr('Open in default app')}
                  onPress={() => void runFileAction('openInDefaultApp', model.openInDefaultApp!)}
                />
              </If>
            </View>
          </View>

          {ask.editor.viewChat()}
          {ask.message()}
          <If when={finding()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                paddingHorizontal: 8,
                paddingVertical: 5,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                backgroundColor: theme().surfaces.inline.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
              }}
            >
              <Icon name="search" size={13} color={theme().surfaces.inline.foregrounds.muted} />
              <Input
                ref={(node) => {
                  findInputRef = node ?? undefined;
                }}
                accessibilityLabel={tr('Find in PDF')}
                placeholder={tr('Find in PDF…')}
                value={searchQuery()}
                onChange={({ value }) => scheduleSearch(value)}
                onSubmit={() => {
                  cancelSearchTimer();
                  if (searchMatchCount() > 0) {
                    postToViewer({ type: 'search_navigate', direction: 'next' });
                  } else {
                    postToViewer({ type: 'search', query: searchQuery() });
                  }
                }}
                style={{
                  flex: 1,
                  minWidth: 100,
                  height: 24,
                  color: theme().surfaces.inline.foregrounds.text,
                  fontSize: FONT_SIZES.caption,
                }}
              />
              <If when={Boolean(searchSummary())}>
                <Text
                  style={{ ...captionStyle(), color: theme().surfaces.inline.foregrounds.muted }}
                >
                  {searchSummary()}
                </Text>
              </If>
              <ToolbarIconButton
                icon="up"
                label={tr('Previous match')}
                disabled={searchMatchCount() === 0}
                onPress={() => postToViewer({ type: 'search_navigate', direction: 'prev' })}
              />
              <ToolbarIconButton
                icon="down"
                label={tr('Next match')}
                disabled={searchMatchCount() === 0}
                onPress={() => postToViewer({ type: 'search_navigate', direction: 'next' })}
              />
              <ToolbarIconButton icon="close" label={tr('Close find')} onPress={closeSearch} />
            </View>
          </If>

          <If
            when={Boolean(modelReadError())}
            else={
              <If when={(model.stale() || versionMismatch()) && !activeError()}>
                <InlineCallout
                  tone="warning"
                  message={tr('This PDF changed on disk. Reload to view the latest version.')}
                  action={{ label: tr('Reload'), onPress: reloadViewer }}
                />
              </If>
            }
          >
            <InlineCallout
              tone="danger"
              message={modelReadError()}
              action={{ label: tr('Retry'), onPress: reloadViewer }}
            />
          </If>

          <View
            style={{
              flex: 1,
              minHeight: 0,
              borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
              overflow: 'hidden',
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
              backgroundColor: theme().surfaces.panel.background,
              position: 'relative',
            }}
          >
            <If
              when={activeError() !== null}
              else={
                <View
                  style={{ flex: 1, minHeight: 0 }}
                  onLayout={({ bounds }) => ask.resize(bounds.size.width, bounds.size.height)}
                >
                  <If when={source().kind === 'src'}>
                    <WebView
                      ref={(node) => {
                        webViewRef = node ?? undefined;
                        if (!node) webReady.set(false);
                      }}
                      src={(source() as { kind: 'src'; url: string }).url}
                      allowNavigation={['127.0.0.1']}
                      incognito
                      scrollable
                      javaScriptEnabled
                      style={{ flex: 1, minHeight: 0 }}
                      onMessage={({ data }) => handleMessage(data)}
                      onError={handleWebViewError}
                    />
                  </If>
                  <If when={source().kind === 'html'}>
                    <WebView
                      ref={(node) => {
                        webViewRef = node ?? undefined;
                        if (!node) webReady.set(false);
                      }}
                      html={(source() as { kind: 'html'; html: string }).html}
                      allowNavigation={[]}
                      incognito
                      scrollable
                      javaScriptEnabled
                      style={{ flex: 1, minHeight: 0 }}
                      onMessage={({ data }) => handleMessage(data)}
                      onError={handleWebViewError}
                    />
                  </If>
                  {ask.floating()}
                  {ask.editor.panel()}
                  <If
                    when={
                      (loadingDoc() || source().kind === 'loading' || modelLoading()) &&
                      !modelReadError()
                    }
                  >
                    <View
                      style={{
                        position: 'absolute',
                        top: 0,
                        right: 0,
                        bottom: 0,
                        left: 0,
                        alignItems: 'center',
                        justifyContent: 'center',
                        backgroundColor: theme().surfaces.panel.background,
                        gap: 8,
                      }}
                    >
                      <Icon
                        name="file"
                        size={20}
                        color={theme().surfaces.panel.foregrounds.muted}
                      />
                      <Text
                        style={{
                          ...captionStyle(),
                          color: theme().surfaces.panel.foregrounds.secondary,
                        }}
                      >
                        {tr('Loading PDF preview…')}
                      </Text>
                    </View>
                  </If>
                </View>
              }
            >
              <View
                style={{
                  flex: 1,
                  padding: 20,
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 12,
                }}
              >
                <View
                  accessibilityElementsHidden
                  style={{
                    width: 36,
                    height: 36,
                    borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                    backgroundColor: theme().surfaces.inline.background,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon
                    name={errorCopy(activeError()!).icon}
                    size={18}
                    color={theme().surfaces.inline.foregrounds.secondary}
                  />
                </View>
                <Text
                  style={{
                    ...bodyStyle(),
                    color: theme().surfaces.panel.foregrounds.secondary,
                    textAlign: 'center',
                    maxWidth: 360,
                  }}
                >
                  {errorCopy(activeError()!).text}
                </Text>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    flexWrap: 'wrap',
                    justifyContent: 'center',
                  }}
                >
                  <Button
                    emphasis="default"
                    accessibilityLabel={tr('Reload PDF')}
                    style={[
                      resolveControlStyle(theme(), { touch: isTouch() }),
                      { paddingHorizontal: 10, paddingVertical: 5 },
                    ]}
                    focusStyle={resolveControlFocusStyle(theme())}
                    onPress={reloadViewer}
                  >
                    <Text
                      style={{
                        ...captionStyle(),
                        color: theme().surfaces.panel.foregrounds.text,
                      }}
                    >
                      {tr('Reload')}
                    </Text>
                  </Button>
                  <PdfFileActions model={model} />
                </View>
              </View>
            </If>
          </View>
        </View>
      }
    >
      <PdfSummaryCard model={model} pdf={props.pdf} reason="unavailable" />
    </If>
  );
}
