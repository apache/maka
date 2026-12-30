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
  Scroll,
  Text,
  View,
  cleanup,
  computed,
  effect,
  host,
  platform,
  signal,
  type JSX,
} from 'nsh';
import {
  Button,
  Divider,
  INSPECTOR_HEADER_HEIGHT,
  IconButton,
  MakaUiProvider,
  Pill,
  SegmentedControl,
  Select,
  StatusDot,
  Surface,
  UI_RUNTIME_CONTRACT_VERSION,
  auditThemeContrast,
  createUiThemeAdapter,
  fontFamilies,
  lookIds,
  proportionalLineHeight,
  resolveTheme,
  type LookId,
  type ResolvedTheme,
  type UiRuntimeContract,
} from '../index.ts';
import { GalleryIcon } from './GalleryIcons.tsx';
import {
  AntiPatternsSection,
  ComponentsSection,
  FoundationsSection,
  OverviewSection,
  PatternsSection,
  RecipesSection,
} from './GallerySections.tsx';
import {
  GALLERY_DENSITY_SCALES,
  GALLERY_SCENARIOS,
  GALLERY_SECTIONS,
  resolveGalleryLook,
  type GalleryColorScheme,
  type GalleryDensity,
  type GalleryReplayState,
  type GallerySectionId,
  type SidebarPolarity,
} from './scenarios.ts';

type GalleryHostCommand = Partial<GalleryReplayState> & {
  readonly seq?: number;
};

function readParamString(key: string): string | undefined {
  const raw = (host?.params as Record<string, unknown> | undefined)?.[key];
  return typeof raw === 'string' && raw.length > 0 ? raw : undefined;
}

function readParamBool(key: string, fallback: boolean): boolean {
  const raw = (host?.params as Record<string, unknown> | undefined)?.[key];
  if (typeof raw === 'boolean') return raw;
  if (raw === '1' || raw === 'true') return true;
  if (raw === '0' || raw === 'false') return false;
  return fallback;
}

function parseLookId(value: string | undefined): LookId {
  return value && (lookIds as readonly string[]).includes(value) ? (value as LookId) : 'paper';
}

function parseSectionId(value: string | undefined): GallerySectionId {
  const ids = GALLERY_SECTIONS.map((s) => s.id);
  return value && ids.includes(value as GallerySectionId)
    ? (value as GallerySectionId)
    : 'overview';
}

function parseScheme(value: string | undefined): GalleryColorScheme {
  return value === 'dark' ? 'dark' : 'light';
}

function parseSidebar(value: string | undefined): SidebarPolarity {
  return value === 'charcoal' || value === 'obsidian' ? value : 'matched';
}

function parseDensity(value: string | undefined): GalleryDensity {
  return value === 'compact' || value === 'comfortable' ? value : 'default';
}

export function GalleryApp(): JSX.Element {
  const lookId = signal<LookId>(parseLookId(readParamString('look')));
  const scheme = signal<GalleryColorScheme>(parseScheme(readParamString('scheme')));
  const highContrast = signal<boolean>(readParamBool('highContrast', false));
  const sidebarPolarity = signal<SidebarPolarity>(parseSidebar(readParamString('sidebar')));
  const density = signal<GalleryDensity>(parseDensity(readParamString('density')));
  const reducedMotion = signal<boolean>(readParamBool('reducedMotion', false));
  const activeSection = signal<GallerySectionId>(parseSectionId(readParamString('section')));
  const toastText = signal<string | null>(null);

  const resolvedTheme = computed<ResolvedTheme>(() =>
    resolveTheme({
      look: resolveGalleryLook(lookId(), scheme(), sidebarPolarity()),
      environment: {
        systemColorScheme: scheme(),
        colorSchemePreference: scheme(),
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: highContrast(),
        reducedMotion: reducedMotion(),
        uiScale: GALLERY_DENSITY_SCALES[density()],
      },
    }),
  );

  let toastTimer: ReturnType<typeof setTimeout> | null = null;
  const showToast: UiRuntimeContract<JSX.Element>['toast'] = (input) => {
    if (toastTimer !== null) {
      clearTimeout(toastTimer);
    }
    toastText.set(input.title ?? input.message ?? 'Action completed');
    toastTimer = setTimeout(() => {
      toastTimer = null;
      toastText.set(null);
    }, 2800);
  };

  const effectiveHighContrast = () => resolvedTheme().highContrast;
  const lookEnforcesHighContrast = () =>
    effectiveHighContrast() &&
    resolveTheme({
      look: resolveGalleryLook(lookId(), scheme(), sidebarPolarity()),
      environment: {
        systemColorScheme: scheme(),
        colorSchemePreference: scheme(),
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: false,
        reducedMotion: reducedMotion(),
        uiScale: GALLERY_DENSITY_SCALES[density()],
      },
    }).highContrast;

  let sectionLeaveGuard: ((onProceed: () => void) => boolean) | null = null;
  const registerLeaveGuard = (guard: ((onProceed: () => void) => boolean) | null) => {
    sectionLeaveGuard = guard;
  };
  const navigateSection = (next: GallerySectionId) => {
    if (next === activeSection()) return;
    if (sectionLeaveGuard) {
      sectionLeaveGuard(() => activeSection.set(next));
      return;
    }
    activeSection.set(next);
  };

  const uiRuntime: UiRuntimeContract<JSX.Element> = {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolvedTheme),
    icon(name, iconProps) {
      const color = () => {
        const raw = iconProps?.color;
        if (typeof raw === 'function') return raw();
        return raw ?? resolvedTheme().colors.secondary;
      };
      return <GalleryIcon name={name} size={iconProps?.size ?? 14} color={color()} />;
    },
    toast: showToast,
    overlays: {
      toast: showToast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
      highContrast: () => effectiveHighContrast(),
      reducedMotion: () => reducedMotion(),
      uiScale: () => GALLERY_DENSITY_SCALES[density()],
      isTouchIdiom: () => platform.idiom === 'phone' || platform.idiom === 'pad',
    },
  };

  // Host replay bridge for deterministic 2x native AppKit screenshot capture.
  let renderedTimer: ReturnType<typeof setTimeout> | null = null;
  let stopHostListener: (() => void) | undefined;
  if (typeof host?.on === 'function') {
    stopHostListener = host.on<GalleryHostCommand>('gallery.setState', (cmd) => {
      if (cmd && typeof cmd === 'object') {
        if (cmd.lookId) lookId.set(parseLookId(cmd.lookId));
        if (cmd.scheme) scheme.set(parseScheme(cmd.scheme));
        if (typeof cmd.highContrast === 'boolean') highContrast.set(cmd.highContrast);
        if (cmd.sidebarPolarity) sidebarPolarity.set(parseSidebar(cmd.sidebarPolarity));
        if (cmd.density) density.set(parseDensity(cmd.density));
        if (typeof cmd.reducedMotion === 'boolean') reducedMotion.set(cmd.reducedMotion);
        if (cmd.section) activeSection.set(parseSectionId(cmd.section));
      }
      const seq = cmd?.seq ?? 0;
      if (renderedTimer !== null) {
        clearTimeout(renderedTimer);
      }
      renderedTimer = setTimeout(() => {
        renderedTimer = null;
        try {
          host.post('gallery.rendered', {
            seq,
            section: activeSection(),
            lookId: lookId(),
            scheme: scheme(),
            highContrast: effectiveHighContrast(),
            sidebarPolarity: sidebarPolarity(),
          });
        } catch {
          // Ignore when running headless without a host handler.
        }
      }, 80);
    });
  }

  cleanup(() => {
    stopHostListener?.();
    if (renderedTimer !== null) {
      clearTimeout(renderedTimer);
      renderedTimer = null;
    }
    if (toastTimer !== null) {
      clearTimeout(toastTimer);
      toastTimer = null;
    }
  });

  effect(() => {
    const currentSection = activeSection();
    if (typeof host?.post === 'function') {
      try {
        host.post('gallery.ready', { section: currentSection });
      } catch {
        // Ignore when host does not subscribe.
      }
    }
  });

  const audit = () => auditThemeContrast(resolvedTheme());
  const currentMeta = () =>
    GALLERY_SECTIONS.find((s) => s.id === activeSection()) ?? GALLERY_SECTIONS[0];

  return (
    <MakaUiProvider runtime={uiRuntime}>
      <View
        testID="gallery-root"
        style={{
          width: '100%',
          height: '100%',
          flex: 1,
          flexDirection: 'row',
          backgroundColor: resolvedTheme().surfaces.panel.background,
        }}
      >
        <Surface
          level="canvas"
          testID="gallery-sidebar"
          style={{
            width: 236,
            borderRightWidth: resolvedTheme().geometry.lineWidth,
            borderRightColor: resolvedTheme().surfaces.canvas.border,
            padding: 14,
            gap: 12,
            justifyContent: 'space-between',
          }}
        >
          <View style={{ gap: 12 }}>
            <View style={{ gap: 4, paddingHorizontal: 4 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <StatusDot tone="accent" surface="canvas" />
                <Text
                  style={{
                    fontSize: resolvedTheme().typography.scaledFontSizes.body + 1,
                    fontWeight: '700',
                    color: resolvedTheme().surfaces.canvas.foregrounds.text,
                  }}
                >
                  Maka Design
                </Text>
              </View>
              <Text
                style={{
                  fontSize: resolvedTheme().typography.scaledFontSizes.caption,
                  color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                }}
              >
                Native UI Gallery · {GALLERY_SCENARIOS.length} Scenarios
              </Text>
            </View>

            <Divider surface="canvas" />

            <View style={{ gap: 4 }}>
              {GALLERY_SECTIONS.map((sec) => {
                const isSelected = () => activeSection() === sec.id;
                return (
                  <Button
                    testID={`gallery-nav-${sec.id}`}
                    emphasis={isSelected() ? 'default' : 'quiet'}
                    surface="canvas"
                    fullWidth
                    size="md"
                    selected={isSelected()}
                    onPress={() => navigateSection(sec.id)}
                    style={{ justifyContent: 'space-between', paddingHorizontal: 10 }}
                  >
                    <View
                      style={{
                        flex: 1,
                        flexDirection: 'row',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 8,
                      }}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                        <GalleryIcon
                          name={sec.icon}
                          size={14}
                          color={
                            isSelected()
                              ? resolvedTheme().surfaces.canvas.foregrounds.text
                              : resolvedTheme().surfaces.canvas.foregrounds.secondary
                          }
                        />
                        <Text
                          style={{
                            fontSize: resolvedTheme().typography.scaledFontSizes.small,
                            fontWeight: isSelected() ? '600' : '500',
                            color: isSelected()
                              ? resolvedTheme().surfaces.canvas.foregrounds.text
                              : resolvedTheme().surfaces.canvas.foregrounds.secondary,
                          }}
                        >
                          {sec.label}
                        </Text>
                      </View>
                      <Text
                        style={{
                          fontSize: resolvedTheme().typography.scaledFontSizes.caption,
                          fontFamily: fontFamilies.mono,
                          color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                        }}
                      >
                        {sec.layerBadge}
                      </Text>
                    </View>
                  </Button>
                );
              })}
            </View>
          </View>

          <View style={{ gap: 8 }}>
            <Divider surface="canvas" />
            <View style={{ gap: 6, paddingHorizontal: 4 }}>
              <Text
                style={{
                  fontSize: resolvedTheme().typography.scaledFontSizes.caption,
                  fontWeight: '600',
                  color: resolvedTheme().surfaces.canvas.foregrounds.secondary,
                }}
              >
                Sidebar Polarity
              </Text>
              <View style={{ flexDirection: 'row', gap: 4, flexWrap: 'wrap' }}>
                {(
                  [
                    ['matched', 'Auto'],
                    ['charcoal', '#333'],
                    ['obsidian', '#101010'],
                  ] as const
                ).map(([mode, label]) => (
                  <Button
                    testID={`gallery-sidebar-${mode}`}
                    label={label}
                    size="sm"
                    surface="canvas"
                    emphasis={sidebarPolarity() === mode ? 'primary' : 'quiet'}
                    onPress={() => sidebarPolarity.set(mode)}
                  />
                ))}
              </View>
            </View>
            <View
              testID="gallery-audit-summary"
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                paddingHorizontal: 4,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                <StatusDot tone={audit().pass ? 'success' : 'danger'} surface="canvas" />
                <Text
                  style={{
                    fontSize: resolvedTheme().typography.scaledFontSizes.caption,
                    color: resolvedTheme().surfaces.canvas.foregrounds.secondary,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {audit().pass
                    ? `Audit ${audit().entries.length} PASS`
                    : `Audit ${audit().failures.length} FAIL`}
                </Text>
              </View>
              <Text
                style={{
                  fontSize: resolvedTheme().typography.scaledFontSizes.caption,
                  color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                }}
              >
                {effectiveHighContrast() ? 'AAA 7:1' : 'AA 4.5:1'}
              </Text>
            </View>
            <Text
              style={{
                fontSize: resolvedTheme().typography.scaledFontSizes.caption - 1,
                color: resolvedTheme().surfaces.canvas.foregrounds.muted,
                paddingHorizontal: 4,
              }}
            >
              7 surfaces · excl. disabled
            </Text>
          </View>
        </Surface>

        <View
          style={{
            flex: 1,
            minWidth: 0,
            height: '100%',
            backgroundColor: resolvedTheme().surfaces.panel.background,
          }}
        >
          <View
            testID="gallery-toolbar"
            style={{
              minHeight: INSPECTOR_HEADER_HEIGHT + 12,
              paddingHorizontal: 18,
              paddingVertical: 8,
              borderBottomWidth: resolvedTheme().geometry.lineWidth,
              borderBottomColor: resolvedTheme().colors.lineSoft,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 12,
              flexWrap: 'wrap',
            }}
          >
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Pill label={currentMeta().layerBadge} tone="accent" size="sm" />
              <Text
                style={{
                  fontSize: resolvedTheme().typography.scaledFontSizes.body,
                  fontWeight: '600',
                  color: resolvedTheme().colors.text,
                }}
              >
                {currentMeta().label}
              </Text>
              {toastText() ? <Pill label={toastText()!} tone="success" size="sm" /> : null}
            </View>

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
              <View style={{ width: 144 }}>
                <Select
                  size="sm"
                  value={lookId()}
                  onChange={(next) => {
                    if (next) lookId.set(next as LookId);
                  }}
                  options={lookIds.map((id) => ({ value: id, label: id }))}
                />
              </View>

              <SegmentedControl
                size="sm"
                value={scheme()}
                onChange={(v) => scheme.set(v)}
                options={[
                  { value: 'light', label: 'Light', testID: 'gallery-scheme-light' },
                  { value: 'dark', label: 'Dark', testID: 'gallery-scheme-dark' },
                ]}
              />

              <Button
                testID="gallery-high-contrast-toggle"
                label={effectiveHighContrast() ? 'HC On' : 'HC Off'}
                size="sm"
                emphasis={effectiveHighContrast() ? 'primary' : 'default'}
                disabled={lookEnforcesHighContrast()}
                accessibilityLabel={
                  lookEnforcesHighContrast()
                    ? 'High contrast enforced by active Look'
                    : effectiveHighContrast()
                      ? 'High contrast enabled'
                      : 'High contrast disabled'
                }
                onPress={() => {
                  if (lookEnforcesHighContrast()) return;
                  highContrast.set(!highContrast());
                }}
              />

              <SegmentedControl
                size="sm"
                value={density()}
                onChange={(v) => density.set(v)}
                options={[
                  { value: 'compact', label: '0.92x' },
                  { value: 'default', label: '1.0x' },
                  { value: 'comfortable', label: '1.12x' },
                ]}
              />

              <IconButton
                testID="gallery-reduced-motion-toggle"
                icon={reducedMotion() ? 'pause' : 'play'}
                size="sm"
                emphasis={reducedMotion() ? 'default' : 'subtle'}
                label={reducedMotion() ? 'Reduced motion enabled' : 'Motion enabled'}
                tooltip={reducedMotion() ? 'Reduced motion ON' : 'Standard motion'}
                onPress={() => reducedMotion.set(!reducedMotion())}
              />
            </View>
          </View>

          <Scroll style={{ flex: 1 }}>
            <View style={{ padding: 20, gap: 16 }}>
              <View style={{ gap: 3 }}>
                <Text
                  style={{
                    fontSize: resolvedTheme().typography.scaledFontSizes.title + 2,
                    lineHeight: proportionalLineHeight(
                      resolvedTheme().typography.scaledFontSizes.title + 2,
                    ),
                    fontWeight: '700',
                    color: resolvedTheme().colors.text,
                  }}
                >
                  {currentMeta().label}
                </Text>
                <Text
                  style={{
                    fontSize: resolvedTheme().typography.scaledFontSizes.small,
                    color: resolvedTheme().colors.secondary,
                  }}
                >
                  {currentMeta().description}
                </Text>
              </View>

              {activeSection() === 'overview' ? (
                <OverviewSection
                  lookId={lookId}
                  onSelectLook={(next) => lookId.set(next)}
                  onNavigateSection={(sec) => navigateSection(sec)}
                  sidebarPolarity={sidebarPolarity}
                />
              ) : null}
              {activeSection() === 'foundations' ? <FoundationsSection /> : null}
              {activeSection() === 'recipes' ? (
                <RecipesSection
                  sidebarPolarity={sidebarPolarity}
                  onChangeSidebarPolarity={(p) => sidebarPolarity.set(p)}
                />
              ) : null}
              {activeSection() === 'components' ? <ComponentsSection /> : null}
              {activeSection() === 'patterns' ? (
                <PatternsSection registerLeaveGuard={registerLeaveGuard} />
              ) : null}
              {activeSection() === 'antipatterns' ? <AntiPatternsSection /> : null}
            </View>
          </Scroll>
        </View>
      </View>
    </MakaUiProvider>
  );
}
