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

import { cleanup, effect, Image, importModule, platform, signal, Text, untracked, View } from 'nsh';
import type { ViewRef } from 'nsh';
import { TextView } from 'nsh/base';
import { host } from 'maka/host';
import type { DiagramPalette, diagramSvg as DiagramSvgFn } from './mermaid';

const MERMAID_CHUNK_ID = 'maka-mermaid.js';
let mermaidModule: Promise<{ diagramSvg: typeof DiagramSvgFn }> | null = null;

export function loadDiagramSvg() {
  if (!mermaidModule) {
    const hostLoader = (
      host as unknown as {
        loadDiagramSvg?: () => Promise<{ diagramSvg: typeof DiagramSvgFn }>;
      }
    ).loadDiagramSvg;
    const loader =
      typeof hostLoader === 'function'
        ? hostLoader()
        : importModule<{ diagramSvg: typeof DiagramSvgFn }>(MERMAID_CHUNK_ID);
    mermaidModule = loader.catch((error) => {
      mermaidModule = null;
      throw error;
    });
  }
  return mermaidModule;
}
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { Icon } from './Icon';
import { ImageViewer, type ViewerImage } from './ImageViewer';
import { tr } from './locale';
import {
  Button,
  defaultPaletteColors,
  FONT_SIZES,
  lookRadius,
  PILL,
  type ResolvedTheme,
  resolveButtonRecipe,
  resolveFocusRingStyle,
  resolveSurfaceStatusForeground,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';

type RenderedDiagram = { uri: string; width: number; height: number };
type Presentation =
  | { kind: 'loading' }
  | ({ kind: 'image' } & RenderedDiagram)
  | { kind: 'error'; message: string };

const DARK_COLORS = defaultPaletteColors(true);
const DARK_PALETTE: DiagramPalette = {
  background: DARK_COLORS.background,
  text: DARK_COLORS.text,
  muted: DARK_COLORS.muted,
  secondary: DARK_COLORS.secondary,
  surface: DARK_COLORS.surface,
  raised: DARK_COLORS.raised,
  line: DARK_COLORS.line,
  accent: DARK_COLORS.accent,
  danger: DARK_COLORS.danger,
};

const MERMAID_CACHE_MAX = 64;
const MERMAID_CACHE_MAX_CHARS = 8_000_000;
const MERMAID_KEY_SEP = '\u0000';
const mermaidCache = new Map<string, RenderedDiagram>();
const latestMermaidKeyByTheme = new Map<string, string>();
let mermaidCacheChars = 0;

function currentMermaidPalette(theme: ResolvedTheme): DiagramPalette {
  const c = theme.colors;
  const fg = theme.surfaces.panel.foregrounds;
  return {
    background: theme.surfaces.panel.background,
    text: fg.text,
    muted: fg.muted,
    secondary: fg.secondary,
    surface: theme.surfaces.inline.background,
    raised: theme.dark && !theme.terminal ? c.pressed : c.raised,
    line: c.line,
    accent: c.accent,
    danger: resolveSurfaceStatusForeground(theme, 'panel', 'danger'),
  };
}

function mermaidPaletteKey(palette: DiagramPalette): string {
  return [
    palette.background,
    palette.text,
    palette.muted,
    palette.secondary,
    palette.surface,
    palette.raised,
    palette.line,
    palette.accent,
    palette.danger,
  ].join('|');
}

function cacheRemoveMermaid(key: string): void {
  const existing = mermaidCache.get(key);
  if (!existing) return;
  mermaidCache.delete(key);
  mermaidCacheChars -= existing.uri.length;
}

function cacheGetMermaid(key: string): RenderedDiagram | undefined {
  const hit = mermaidCache.get(key);
  if (!hit) return undefined;
  mermaidCache.delete(key);
  mermaidCache.set(key, hit);
  return hit;
}

function cacheGetLatestMermaid(themeKey: string): RenderedDiagram | undefined {
  const exactKey = latestMermaidKeyByTheme.get(themeKey);
  if (exactKey === undefined) return undefined;
  const hit = cacheGetMermaid(exactKey);
  if (!hit) {
    latestMermaidKeyByTheme.delete(themeKey);
    return undefined;
  }
  latestMermaidKeyByTheme.delete(themeKey);
  latestMermaidKeyByTheme.set(themeKey, exactKey);
  return hit;
}

function cacheSetMermaid(exactKey: string, themeKey: string, value: RenderedDiagram): void {
  if (value.uri.length > MERMAID_CACHE_MAX_CHARS / 4) return;
  cacheRemoveMermaid(exactKey);
  mermaidCache.set(exactKey, value);
  mermaidCacheChars += value.uri.length;
  latestMermaidKeyByTheme.delete(themeKey);
  latestMermaidKeyByTheme.set(themeKey, exactKey);
  while (mermaidCache.size > MERMAID_CACHE_MAX || mermaidCacheChars > MERMAID_CACHE_MAX_CHARS) {
    const oldest = mermaidCache.keys().next().value;
    if (oldest === undefined) break;
    cacheRemoveMermaid(oldest);
  }
  while (latestMermaidKeyByTheme.size > MERMAID_CACHE_MAX) {
    const oldest = latestMermaidKeyByTheme.keys().next().value;
    if (oldest === undefined) break;
    latestMermaidKeyByTheme.delete(oldest);
  }
}

export const mermaidExtensions = [{ name: 'mermaid', language: 'mermaid' }];

export function MermaidView(props: { source(): string; editable?: boolean }) {
  const code = () => (
    <TextView
      document={{ blocks: [{ type: 'codeBlock', language: 'mermaid', code: props.source() }] }}
      selectable
      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
      codeBlockActions={codeBlockActions()}
      styles={codeBlockStyles(useResolvedTheme().surfaces.panel.foregrounds.text, 12)}
    />
  );
  if (useResolvedTheme().terminal) return code();

  const width = signal(0);
  const initialSource = untracked(() => props.source());
  const initialThemeKey = untracked(
    () =>
      mermaidPaletteKey(currentMermaidPalette(useResolvedTheme())) +
      MERMAID_KEY_SEP +
      initialSource,
  );
  const initialCached = cacheGetLatestMermaid(initialThemeKey);
  const state = signal<Presentation>(
    initialCached ? { kind: 'image', ...initialCached } : { kind: 'loading' },
  );
  const sourceShown = signal(false);
  const viewerImage = signal<ViewerImage | null>(null);
  const sourceLabel = () => (sourceShown() ? tr('Hide diagram source') : tr('Show diagram source'));
  let alive = true;
  let generation = 0;
  let viewerGeneration = 0;
  let running = false;
  let frame: ReturnType<typeof requestAnimationFrame> | undefined;
  let lastSource: string | undefined;
  let expandButton: ViewRef | undefined;
  let diagramButton: ViewRef | undefined;
  let opener: ViewRef | undefined;
  let pending: {
    generation: number;
    source: string;
    palette: DiagramPalette;
    maxWidth: number;
  } | null = null;
  const closeViewer = () => {
    viewerGeneration += 1;
    viewerImage.set(null);
    const target = opener;
    opener = undefined;
    if (alive && target) target.focus();
  };
  const openViewer = (selected: RenderedDiagram, trigger?: ViewRef) => {
    if (!alive) return;
    opener = trigger;
    const title = tr('Mermaid diagram');
    if (useResolvedTheme().dark) {
      viewerGeneration += 1;
      viewerImage.set({ ...selected, title });
      return;
    }
    // Pele SVGs have transparent backgrounds; render a dark-palette copy for the always-dark viewer.
    const current = ++viewerGeneration;
    const source = props.source();
    const maxWidth = Math.max(Math.floor(width()), selected.width);
    void (async () => {
      try {
        const { diagramSvg } = await loadDiagramSvg();
        const darkDiagram = diagramSvg(source, DARK_PALETTE, maxWidth);
        const uri = await host.diagramImage(darkDiagram.svg);
        if (alive && viewerGeneration === current) {
          viewerImage.set({ uri, width: darkDiagram.width, height: darkDiagram.height, title });
        }
      } catch {
        if (alive && viewerGeneration === current) {
          viewerImage.set({ ...selected, title });
        }
      }
    })();
  };
  const drain = async () => {
    if (!alive || running || !pending) return;
    const request = pending;
    pending = null;
    running = true;
    try {
      const { diagramSvg } = await loadDiagramSvg();
      const diagram = diagramSvg(request.source, request.palette, request.maxWidth);
      const uri = await host.diagramImage(diagram.svg);
      const rendered: RenderedDiagram = { uri, width: diagram.width, height: diagram.height };
      const paletteKey = mermaidPaletteKey(request.palette);
      cacheSetMermaid(
        paletteKey + MERMAID_KEY_SEP + request.maxWidth + MERMAID_KEY_SEP + request.source,
        paletteKey + MERMAID_KEY_SEP + request.source,
        rendered,
      );
      if (alive && generation === request.generation) state.set({ kind: 'image', ...rendered });
    } catch (error) {
      if (alive && generation === request.generation)
        state.set({
          kind: 'error',
          message: error instanceof Error ? error.message : String(error),
        });
    } finally {
      running = false;
      schedule();
    }
  };
  const schedule = () => {
    if (!alive || running || frame !== undefined || !pending) return;
    frame = requestAnimationFrame(() => {
      frame = undefined;
      void drain();
    });
  };
  effect(() => {
    const source = props.source();
    const maxWidth = Math.floor(width());
    const palette = currentMermaidPalette(useResolvedTheme());
    const paletteKey = mermaidPaletteKey(palette);
    const themeKey = paletteKey + MERMAID_KEY_SEP + source;
    const sourceChanged = lastSource !== undefined && lastSource !== source;
    if (sourceChanged) {
      viewerGeneration += 1;
      viewerImage.set(null);
    }
    lastSource = source;
    const current = ++generation;
    if (maxWidth > 0) {
      const exact = cacheGetMermaid(
        paletteKey + MERMAID_KEY_SEP + maxWidth + MERMAID_KEY_SEP + source,
      );
      if (exact) {
        pending = null;
        state.set({ kind: 'image', ...exact });
        return;
      }
    }
    const warm = cacheGetLatestMermaid(themeKey);
    if (warm) {
      state.set({ kind: 'image', ...warm });
    } else if (sourceChanged || untracked(state).kind !== 'image') {
      state.set({ kind: 'loading' });
    }
    pending = maxWidth > 0 ? { generation: current, source, palette, maxWidth } : null;
    schedule();
  });
  cleanup(() => {
    alive = false;
    pending = null;
    viewerGeneration += 1;
    if (frame !== undefined) cancelAnimationFrame(frame);
  });
  const images = () => {
    const current = state();
    return current.kind === 'image' ? [current] : [];
  };
  const status = () => {
    const current = state();
    return current.kind === 'error'
      ? tr('Diagram unavailable: {reason}', { reason: current.message })
      : tr('Rendering diagram…');
  };
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <View
      style={{ width: '100%', gap: 8 }}
      onLayout={({ bounds }) => width.set(Math.floor(bounds.size.width))}
    >
      <If when={!props.editable}>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}
        >
          <Text style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.muted }}>
            Mermaid
          </Text>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
            <If when={state().kind === 'image'}>
              <Button
                emphasis="quiet"
                ref={(node) => {
                  expandButton = node;
                }}
                accessibilityLabel={tr('Open diagram full screen')}
                tooltip={<Tooltip content={tr('Open full screen')} />}
                style={{
                  padding: 4,
                  minHeight: 24,
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
                focusStyle={resolveFocusRingStyle(theme())}
                onPress={() => {
                  const current = state();
                  if (current.kind === 'image') openViewer(current, expandButton);
                }}
              >
                <Icon
                  name="expand"
                  color={resolveButtonRecipe(theme(), { emphasis: 'quiet' }).iconColor}
                />
              </Button>
            </If>
            <Button
              emphasis="quiet"
              accessibilityLabel={sourceLabel()}
              style={{
                padding: 4,
                minHeight: 24,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, PILL),
              }}
              focusStyle={resolveFocusRingStyle(theme())}
              onPress={() => sourceShown.set(!sourceShown())}
            >
              <Text
                style={{ ...captionStyle(), color: theme().surfaces.panel.foregrounds.secondary }}
              >
                {sourceLabel()}
              </Text>
            </Button>
          </View>
        </View>
      </If>
      <Each of={images()} key={(image) => image.uri}>
        {(image) => {
          const selected = image();
          const interactive = !props.editable;
          const diagram = (
            <Image
              src={selected.uri}
              accessibilityLabel={interactive ? undefined : tr('Mermaid diagram')}
              style={[
                {
                  width: selected.width,
                  maxWidth: '100%',
                  aspectRatio: selected.width / selected.height,
                  objectFit: 'contain',
                },
                interactive && { pointerEvents: 'none' },
              ]}
              onError={({ message }) => {
                if (alive && state() === selected) state.set({ kind: 'error', message });
              }}
            />
          );
          // Editable Markdown preview uses clicks on the diagram to reveal its source fence in place.
          if (props.editable) return diagram;
          return (
            <Button
              ref={(node) => {
                diagramButton = node;
              }}
              emphasis="bare"
              accessibilityLabel={tr('Mermaid diagram')}
              tooltip={<Tooltip content={tr('Open full screen')} />}
              style={{
                alignSelf: 'flex-start',
                maxWidth: '100%',
                padding: 0,
                backgroundColor: 'transparent',
              }}
              focusStyle={resolveFocusRingStyle(theme())}
              onPress={() => openViewer(selected, diagramButton)}
            >
              {diagram}
            </Button>
          );
        }}
      </Each>
      <If when={state().kind === 'error' || (!props.editable && state().kind === 'loading')}>
        <Text
          style={{
            ...captionStyle(),
            color:
              state().kind === 'error'
                ? resolveSurfaceStatusForeground(theme(), 'panel', 'danger')
                : theme().surfaces.panel.foregrounds.muted,
          }}
        >
          {status()}
        </Text>
      </If>
      <If when={sourceShown() || state().kind === 'error'}>{code()}</If>
      <If when={viewerImage()}>
        <ImageViewer images={[viewerImage()!]} close={closeViewer} />
      </If>
    </View>
  );
}
