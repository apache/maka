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
  keymap,
  platform,
  Scroll,
  signal,
  Text,
  View,
  WebView,
  type WebViewRef,
} from 'nsh';
import { Input } from 'nsh/base';
import { InlineCallout } from '../Feedback';
import type { FileView } from '../host';
import { Icon } from '../Icon';
import { tr } from '../locale';
import { hasOpenModalSurface } from '../ModalDialog';
import { formatCount } from '../numberFormat';
import {
  Button,
  bodyTextStyle,
  C,
  captionTextStyle,
  codeTextStyle,
  controlDisabledStyle,
  controlFocusStyle,
  controlHoverStyle,
  controlStyle,
  fontSizes,
  fontWeights,
  isDark,
  lineWidth,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  stateLayer,
  textTooltip,
} from '../ui';
import {
  buildWebPdfShellHtml,
  createPdfRangeBridge,
  formatByteSize,
  parsePdfHeaderVersion,
  type PdfRangeBridge,
  type PdfRangeReader,
  type PdfRangeRequestMessage,
} from './pdfTransport';

export type PdfFileView = Extract<FileView, { kind: 'pdf' }>;

export type PdfViewerModel = {
  target: { title: string };
  externalPath?: string;
  stale(): boolean;
  revision(): number;
  refresh(): void;
  reveal?: () => Promise<void>;
  openInDefaultApp?: () => Promise<void>;
  readRange?: PdfRangeReader;
  pdfViewerUrl?: () => Promise<string>;
  pdfViewerOrigin?: () => Promise<string>;
};

type ZoomMode = 'fit-width' | 'custom';

type ViewerErrorState = {
  code: 'password' | 'invalid' | 'version_mismatch' | 'load_failed';
  message: string;
};

type ViewerInboundMessage =
  | { type: 'ready' }
  | {
      type: 'loaded';
      docId: number;
      pageCount: number;
      currentPage: number;
      scale: number;
      zoomMode: ZoomMode;
    }
  | { type: 'page_change'; docId: number; currentPage: number; pageCount: number }
  | { type: 'scale_change'; docId: number; scale: number; zoomMode: ZoomMode }
  | {
      type: 'search_state';
      docId: number;
      query: string;
      matchIndex: number;
      matchCount: number;
      searching: boolean;
    }
  | PdfRangeRequestMessage
  | {
      type: 'error';
      docId: number;
      code: 'password' | 'invalid' | 'version_mismatch' | 'load_failed';
      message: string;
    };

type WebViewSource =
  | { kind: 'loading' }
  | { kind: 'src'; url: string }
  | { kind: 'html'; html: string }
  | { kind: 'error'; message: string };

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
  return (
    <Button
      accessibilityLabel={props.label}
      tooltip={textTooltip(() => props.label)}
      disabled={props.disabled}
      style={{
        width: 26,
        height: 26,
        borderRadius: radius(6),
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: props.active ? stateLayer('selected') : 'transparent',
      }}
      hoverStyle={quietHoverStyle()}
      activeStyle={quietActiveStyle()}
      focusStyle={quietFocusStyle()}
      disabledStyle={controlDisabledStyle}
      onPress={props.onPress}
    >
      <Icon
        name={props.icon}
        size={14}
        color={props.disabled ? C.muted : props.active ? C.accentText : C.secondary}
      />
    </Button>
  );
}

function TerminalPdfCard(props: { model: PdfViewerModel; pdf: () => PdfFileView }) {
  const versionLabel = () => {
    const ver = parsePdfHeaderVersion(props.pdf().initialChunkBase64);
    return ver ? `PDF ${ver}` : 'PDF';
  };
  const sizeLabel = () => {
    const total = props.pdf().totalBytes;
    return `${formatByteSize(total)} (${formatCount(total)} bytes)`;
  };
  return (
    <Scroll accessibilityLabel={tr('PDF document summary')} style={{ flex: 1, minHeight: 0 }}>
      <View style={{ padding: 16, gap: 12 }}>
        <View
          style={{
            borderWidth: 1,
            borderColor: C.line,
            borderRadius: radius(8),
            backgroundColor: C.card,
            padding: 14,
            gap: 10,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <Icon name="file" size={16} color={C.accentText} />
            <Text
              style={{
                ...bodyTextStyle,
                color: C.text,
                fontWeight: fontWeights.medium,
                flex: 1,
                minWidth: 0,
              }}
            >
              {props.model.target.title}
            </Text>
          </View>
          <View style={{ gap: 4 }}>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {tr('Format: {format}', { format: versionLabel() })}
            </Text>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {tr('Size: {size}', { size: sizeLabel() })}
            </Text>
            <If when={Boolean(props.model.externalPath)}>
              <Text style={{ ...codeTextStyle, fontSize: fontSizes.caption, color: C.muted }}>
                {props.model.externalPath ?? ''}
              </Text>
            </If>
          </View>
          <Text style={{ ...bodyTextStyle, color: C.muted }}>
            {tr(
              'Graphical PDF preview is unavailable in terminal mode. Open this file in Maka Desktop, Web, or an external PDF viewer.',
            )}
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <Button
              accessibilityLabel={tr('Reload PDF')}
              style={[controlStyle(), { paddingHorizontal: 10, paddingVertical: 5 }]}
              hoverStyle={controlHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={controlFocusStyle()}
              onPress={() => props.model.refresh()}
            >
              <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Reload')}</Text>
            </Button>
            <If when={Boolean(props.model.openInDefaultApp)}>
              <Button
                accessibilityLabel={tr('Open in default app')}
                style={[controlStyle(), { paddingHorizontal: 10, paddingVertical: 5 }]}
                hoverStyle={controlHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={controlFocusStyle()}
                onPress={() => void props.model.openInDefaultApp?.()}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>
                  {tr('Open in default app')}
                </Text>
              </Button>
            </If>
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

export function PdfViewer(props: { model: PdfViewerModel; pdf: () => PdfFileView }) {
  if (platform.idiom === 'terminal') {
    return <TerminalPdfCard model={props.model} pdf={props.pdf} />;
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

  const finding = signal(false);
  const searchQuery = signal('');
  const searchMatchIndex = signal(0);
  const searchMatchCount = signal(0);
  const searching = signal(false);

  let mounted = true;
  let webViewRef: WebViewRef | undefined;
  let findInputRef: InputRef | undefined;
  let activeDocId = 0;
  let activeBridge: PdfRangeBridge | null = null;
  let searchTimer: ReturnType<typeof setTimeout> | undefined;

  const postToViewer = (payload: unknown) => {
    if (!mounted || !webViewRef) return;
    webViewRef.postMessage(JSON.stringify(payload));
  };

  const currentThemePalette = () => ({
    background: C.background,
    surface: C.surface,
    text: C.text,
    muted: C.muted,
    border: C.line,
    accent: C.accent,
    selection: stateLayer('selected'),
    isDark: isDark(),
  });

  const disposeBridge = () => {
    const prev = activeBridge;
    activeBridge = null;
    prev?.dispose();
  };

  const closeSearch = () => {
    if (searchTimer !== undefined) {
      clearTimeout(searchTimer);
      searchTimer = undefined;
    }
    finding.set(false);
    searchQuery.set('');
    searchMatchIndex.set(0);
    searchMatchCount.set(0);
    searching.set(false);
    postToViewer({ type: 'search_clear' });
  };

  cleanup(() => {
    mounted = false;
    if (searchTimer !== undefined) {
      clearTimeout(searchTimer);
      searchTimer = undefined;
    }
    disposeBridge();
    try {
      webViewRef?.postMessage(JSON.stringify({ type: 'dispose' }));
    } catch {
      // WebView may already be tearing down.
    }
    webViewRef = undefined;
  });

  // Resolve the offline viewer asset source once per mount.
  void (async () => {
    try {
      if (platform.os === 'web') {
        const origin = await model.pdfViewerOrigin?.();
        if (!mounted) return;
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
        if (!mounted) return;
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
      if (!mounted) return;
      source.set({
        kind: 'error',
        message:
          reason instanceof Error && reason.message
            ? reason.message
            : tr('Could not initialize the PDF viewer.'),
      });
    }
  })();

  // Open or reload the active PDF whenever the WebView boots or file version/revision changes.
  effect(() => {
    const ready = webReady();
    const pdf = props.pdf();
    const _rev = model.revision();
    if (!ready) return;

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
      theme: currentThemePalette(),
    });
  });

  // Sync Maka theme changes into the running PDF viewer.
  effect(() => {
    const palette = currentThemePalette();
    if (!webReady()) return;
    postToViewer({ type: 'theme', palette });
  });

  // Escape closes the find bar cleanly.
  effect(() => {
    if (finding() && !hasOpenModalSurface()) {
      return keymap.bind('escape', () => closeSearch(), { when: 'always' });
    }
  });

  const handleMessage = (raw: string) => {
    if (!mounted) return;
    let parsed: ViewerInboundMessage;
    try {
      parsed = JSON.parse(raw) as ViewerInboundMessage;
    } catch {
      return;
    }
    if (!parsed || typeof parsed !== 'object') return;
    switch (parsed.type) {
      case 'ready':
        webReady.set(true);
        return;
      case 'range_request':
        if (parsed.docId === activeDocId && activeBridge) {
          void activeBridge.handleRangeRequest(parsed);
        }
        return;
      case 'loaded':
        if (parsed.docId !== activeDocId) return;
        loadingDoc.set(false);
        viewerError.set(null);
        pageCount.set(parsed.pageCount);
        currentPage.set(parsed.currentPage);
        pageDraft.set(String(parsed.currentPage));
        scale.set(parsed.scale);
        zoomMode.set(parsed.zoomMode);
        return;
      case 'page_change':
        if (parsed.docId !== activeDocId) return;
        currentPage.set(parsed.currentPage);
        pageCount.set(parsed.pageCount);
        pageDraft.set(String(parsed.currentPage));
        return;
      case 'scale_change':
        if (parsed.docId !== activeDocId) return;
        scale.set(parsed.scale);
        zoomMode.set(parsed.zoomMode);
        return;
      case 'search_state':
        if (parsed.docId !== activeDocId) return;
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
    if (searchTimer !== undefined) clearTimeout(searchTimer);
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
      finding.set(true);
      requestAnimationFrame(() => findInputRef?.focus());
    }
  };

  const canNavigate = () => pageCount() > 0 && !viewerError();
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

  return (
    <View style={{ flex: 1, minHeight: 0, gap: 6 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          paddingBottom: 4,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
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
              borderRadius: radius(5),
              borderWidth: lineWidth(),
              borderColor: C.line,
              backgroundColor: C.surface,
              color: C.text,
              fontSize: fontSizes.caption,
              textAlign: 'center',
            }}
          />
          <Text style={{ ...captionTextStyle, color: C.muted, paddingHorizontal: 2 }}>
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
            width: lineWidth(),
            height: 16,
            backgroundColor: C.lineSoft,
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
            accessibilityLabel={tr('Fit to width')}
            tooltip={textTooltip(() => tr('Fit to width'))}
            disabled={!canNavigate()}
            style={{
              height: 24,
              paddingHorizontal: 7,
              borderRadius: radius(5),
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: zoomMode() === 'fit-width' ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
            onPress={() => applyZoom('fit-width')}
          >
            <Text
              style={{
                ...captionTextStyle,
                color: zoomMode() === 'fit-width' ? C.accentText : C.secondary,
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
            accessibilityLabel={tr('Actual size')}
            tooltip={textTooltip(() => tr('Actual size (100%)'))}
            disabled={!canNavigate()}
            style={{
              height: 24,
              paddingHorizontal: 6,
              borderRadius: radius(5),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            hoverStyle={quietHoverStyle()}
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
            onPress={() => applyZoom('custom', 1.0)}
          >
            <Text style={{ ...captionTextStyle, color: C.secondary }}>100%</Text>
          </Button>
        </View>

        <View style={{ flex: 1, minWidth: 8 }} />

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
          <Text style={{ ...captionTextStyle, color: C.muted, paddingRight: 4 }}>
            {formatByteSize(props.pdf().totalBytes)}
          </Text>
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
              label={tr('Reveal in file manager')}
              onPress={() => void model.reveal?.()}
            />
          </If>
          <If when={Boolean(model.openInDefaultApp)}>
            <ToolbarIconButton
              icon="expand"
              label={tr('Open in default app')}
              onPress={() => void model.openInDefaultApp?.()}
            />
          </If>
          <ToolbarIconButton
            icon="refresh"
            label={tr('Reload PDF')}
            onPress={() => model.refresh()}
          />
        </View>
      </View>

      <If when={finding()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            paddingHorizontal: 8,
            paddingVertical: 5,
            borderRadius: radius(8),
            backgroundColor: C.card,
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
          }}
        >
          <Icon name="search" size={13} color={C.muted} />
          <Input
            ref={(node) => {
              findInputRef = node ?? undefined;
            }}
            accessibilityLabel={tr('Find in PDF')}
            placeholder={tr('Find in PDF…')}
            value={searchQuery()}
            onChange={({ value }) => scheduleSearch(value)}
            onSubmit={() => {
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
              color: C.text,
              fontSize: fontSizes.caption,
            }}
          />
          <If when={Boolean(searchSummary())}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>{searchSummary()}</Text>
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

      <If when={(model.stale() || versionMismatch()) && !activeError()}>
        <InlineCallout
          tone="warning"
          message={tr('This PDF changed on disk. Reload to view the latest version.')}
          action={{ label: tr('Reload'), onPress: () => model.refresh() }}
        />
      </If>

      <View
        style={{
          flex: 1,
          minHeight: 0,
          borderRadius: radius(8),
          overflow: 'hidden',
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
          backgroundColor: C.background,
          position: 'relative',
        }}
      >
        <If
          when={activeError() !== null}
          else={
            <View style={{ flex: 1, minHeight: 0 }}>
              <If when={source().kind === 'src'}>
                <WebView
                  ref={(node) => {
                    webViewRef = node ?? undefined;
                    if (!node) webReady.set(false);
                  }}
                  src={(source() as { kind: 'src'; url: string }).url}
                  incognito
                  scrollable
                  javaScriptEnabled
                  style={{ flex: 1, minHeight: 0 }}
                  onMessage={({ data }) => handleMessage(data)}
                  onError={({ message }) => {
                    if (!mounted) return;
                    loadingDoc.set(false);
                    viewerError.set({
                      code: 'load_failed',
                      message: message || tr('Could not load the PDF viewer.'),
                    });
                  }}
                />
              </If>
              <If when={source().kind === 'html'}>
                <WebView
                  ref={(node) => {
                    webViewRef = node ?? undefined;
                    if (!node) webReady.set(false);
                  }}
                  html={(source() as { kind: 'html'; html: string }).html}
                  incognito
                  scrollable
                  javaScriptEnabled
                  style={{ flex: 1, minHeight: 0 }}
                  onMessage={({ data }) => handleMessage(data)}
                  onError={({ message }) => {
                    if (!mounted) return;
                    loadingDoc.set(false);
                    viewerError.set({
                      code: 'load_failed',
                      message: message || tr('Could not load the PDF viewer.'),
                    });
                  }}
                />
              </If>
              <If when={loadingDoc() || source().kind === 'loading'}>
                <View
                  style={{
                    position: 'absolute',
                    top: 0,
                    right: 0,
                    bottom: 0,
                    left: 0,
                    alignItems: 'center',
                    justifyContent: 'center',
                    backgroundColor: C.background,
                    gap: 8,
                  }}
                >
                  <Icon name="file" size={20} color={C.muted} />
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>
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
                borderRadius: radius(8),
                backgroundColor: C.card,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name={errorCopy(activeError()!).icon} size={18} color={C.secondary} />
            </View>
            <Text
              style={{
                ...bodyTextStyle,
                color: C.secondary,
                textAlign: 'center',
                maxWidth: 360,
              }}
            >
              {errorCopy(activeError()!).text}
            </Text>
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Button
                accessibilityLabel={tr('Reload PDF')}
                style={[controlStyle(), { paddingHorizontal: 12, paddingVertical: 6 }]}
                hoverStyle={controlHoverStyle()}
                activeStyle={quietActiveStyle()}
                focusStyle={controlFocusStyle()}
                onPress={() => {
                  viewerError.set(null);
                  versionMismatch.set(false);
                  model.refresh();
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Reload')}</Text>
              </Button>
              <If when={Boolean(model.openInDefaultApp)}>
                <Button
                  accessibilityLabel={tr('Open in default app')}
                  style={[controlStyle(), { paddingHorizontal: 12, paddingVertical: 6 }]}
                  hoverStyle={controlHoverStyle()}
                  activeStyle={quietActiveStyle()}
                  focusStyle={controlFocusStyle()}
                  onPress={() => void model.openInDefaultApp?.()}
                >
                  <Text style={{ ...captionTextStyle, color: C.text }}>
                    {tr('Open in default app')}
                  </Text>
                </Button>
              </If>
            </View>
          </View>
        </If>
      </View>
    </View>
  );
}
