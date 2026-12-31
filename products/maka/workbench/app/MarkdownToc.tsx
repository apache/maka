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
  Canvas,
  cleanup,
  computed,
  effect,
  List,
  platform,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type ListRef,
  type ViewRef,
} from 'nsh';
import { Popover } from 'nsh/base';
import { Icon } from './Icon';
import { tr } from './locale';
import type { TocHeadingItem, TocLayoutMode } from './markdownTocModel';
import {
  Button,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const ROW_HEIGHT = platform.idiom === 'terminal' ? 16 : 26;
const FADE_HEIGHT = 24;
const RAIL_WIDTH = 20;
const MAX_RAIL_MARKS = 24;
const RAIL_HOVER_CLOSE_MS = 160;
const MARK_WIDTHS = [10, 7, 5] as const;

function TocFade(props: {
  readonly bottom?: boolean;
  readonly height: number;
  readonly width: number;
  readonly surface: () => string;
}) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        {
          position: 'absolute',
          left: 0,
          right: 0,
          top: props.bottom ? undefined : 0,
          bottom: props.bottom ? 0 : undefined,
          height: props.height,
        },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        const bg = props.surface();
        const fade = cx.createLinearGradient(0, 0, 0, props.height);
        fade.addColorStop(0, props.bottom ? `${bg}00` : bg);
        fade.addColorStop(1, props.bottom ? bg : `${bg}00`);
        cx.fillStyle = fade;
        cx.fillRect(0, 0, props.width, props.height);
      }}
    />
  );
}

type TurnHeadingListProps = {
  readonly items: () => readonly TocHeadingItem[];
  readonly active: () => string | null;
  readonly baseLevel: () => number;
  readonly width: () => number;
  readonly availableHeight: () => number;
  readonly floating: boolean;
  readonly firstRef?: (node: ViewRef) => void;
  readonly select: (item: TocHeadingItem) => void;
};

function TocHeadingList(props: TurnHeadingListProps & { readonly turnKey: () => string | null }) {
  return (
    <Each of={[props.turnKey() ?? '']} key={(turn) => turn}>
      {() => (
        <TurnHeadingList
          items={props.items}
          active={props.active}
          baseLevel={props.baseLevel}
          width={props.width}
          availableHeight={props.availableHeight}
          floating={props.floating}
          firstRef={props.firstRef}
          select={props.select}
        />
      )}
    </Each>
  );
}

function TurnHeadingList(props: TurnHeadingListProps) {
  const scrollOffset = signal(0);
  const listRef = signal<ListRef | undefined>(undefined);
  let hovered = false;

  const contentHeight = computed(() => props.items().length * ROW_HEIGHT);
  const frameHeight = computed(() => {
    const maxBudget = Math.min(
      480,
      windowSize().height * 0.65,
      Math.max(0, props.availableHeight() - (props.floating ? 36 : 24)),
    );
    if (platform.idiom === 'terminal') {
      return Math.min(contentHeight(), Math.floor(maxBudget / ROW_HEIGHT) * ROW_HEIGHT);
    }
    return Math.min(contentHeight(), maxBudget);
  });

  const edgeFade = computed(() => {
    const content = contentHeight();
    const frame = frameHeight();
    if (content <= frame + 1) return { top: 0, bottom: 0 };
    const offset = Math.max(0, Math.min(scrollOffset(), content - frame));
    return {
      top: Math.min(FADE_HEIGHT, offset),
      bottom: Math.min(FADE_HEIGHT, Math.max(0, content - frame - offset)),
    };
  });

  const activeIndex = computed(() => {
    const id = props.active();
    return id === null ? -1 : props.items().findIndex((item) => item.id === id);
  });

  effect(() => {
    const list = listRef();
    const index = activeIndex();
    const frame = frameHeight();
    if (!list || index < 0 || frame < ROW_HEIGHT || hovered) return;
    const start = index * ROW_HEIGHT;
    const current = untracked(scrollOffset);
    // NSH can deliver onScroll after the next heading change. Supersede any
    // in-flight scroll even when the last reported viewport contains this row.
    list.scrollToOffset({
      offset: Math.min(start, Math.max(current, start + ROW_HEIGHT - frame, 0)),
      animated: false,
    });
  });

  const theme = () => useResolvedTheme();
  const hostSurface = () => (props.floating ? theme().surfaces.floating : theme().surfaces.panel);
  const surface = () => hostSurface().background;
  const inactiveFg = () => {
    const t = theme();
    const s = hostSurface();
    const hoverBg = resolveOpaqueLayer(s.states.hover, s.background);
    const pressBg = resolveOpaqueLayer(s.states.press, s.background);
    return resolveReadableToneAcross(s.foregrounds.muted, [s.background, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const activeFg = () => {
    const t = theme();
    const s = hostSurface();
    const selBg = resolveOpaqueLayer(s.states.selected, s.background);
    const hoverBg = resolveOpaqueLayer(s.states.hover, s.background);
    const pressBg = resolveOpaqueLayer(s.states.press, s.background);
    return resolveReadableToneAcross(s.foregrounds.text, [s.background, selBg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };

  return (
    <View
      onMouseEnter={() => {
        hovered = true;
      }}
      onMouseLeave={() => {
        hovered = false;
      }}
      style={{ width: props.width(), height: frameHeight(), minHeight: 0 }}
    >
      <List
        ref={(node) => {
          listRef.set(node);
        }}
        testID="markdown-toc-list"
        accessibilityLabel={tr('Table of contents')}
        each={props.items()}
        keyExtractor={(item) => item.id}
        estimatedItemSize={ROW_HEIGHT}
        scrollbar={false}
        onScroll={(event) => scrollOffset.set(event.offset.y)}
        style={{ flex: 1, minHeight: 0 }}
      >
        {(item) => {
          const isActive = () => props.active() === item().id;
          const depth = () => Math.min(3, Math.max(0, item().level - props.baseLevel()));
          return (
            <Button
              ref={
                props.firstRef && item().id === (props.active() ?? props.items()[0]?.id)
                  ? props.firstRef
                  : undefined
              }
              emphasis="quiet"
              surface={props.floating ? 'floating' : 'panel'}
              accessibilityLabel={tr('Jump to section: {title}', { title: item().title })}
              selected={isActive()}
              tooltip={
                props.floating || theme().terminal ? undefined : (
                  <Tooltip
                    placement="right"
                    delay={350}
                    offset={8}
                    margin={16}
                    content={item().title}
                  />
                )
              }
              onPress={() => props.select(item())}
              style={{
                width: '100%',
                height: ROW_HEIGHT,
                minHeight: ROW_HEIGHT,
                paddingVertical: 0,
                borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 6),
                paddingLeft: 8 + depth() * 10,
                paddingRight: 8,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                justifyContent: 'flex-start',
              }}
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <If when={!theme().terminal}>
                <View
                  accessibilityElementsHidden
                  style={{
                    width: 2,
                    height: 12,
                    borderRadius: 1,
                    flexShrink: 0,
                    backgroundColor: isActive() ? theme().colors.text : theme().colors.pressed,
                    opacity: isActive() ? 1 : 0.45,
                  }}
                />
              </If>
              <Text
                style={[
                  {
                    fontSize: FONT_SIZES.secondary,
                    lineHeight: theme().terminal ? 16 : 20,
                    flex: 1,
                    minWidth: 0,
                    color: isActive() ? activeFg() : inactiveFg(),
                    fontWeight: isActive() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {item().title}
              </Text>
            </Button>
          );
        }}
      </List>
      <If when={platform.idiom !== 'terminal' && edgeFade().top > 0}>
        <TocFade height={edgeFade().top} width={props.width()} surface={surface} />
      </If>
      <If when={platform.idiom !== 'terminal' && edgeFade().bottom > 0}>
        <TocFade bottom height={edgeFade().bottom} width={props.width()} surface={surface} />
      </If>
    </View>
  );
}

export type TurnSections = {
  active(turnKey: string): string | null;
  items(turnKey: string): readonly TocHeadingItem[];
  select(turnKey: string, id: string): void;
};

export function SectionList(props: {
  turnKey(): string;
  sections: TurnSections;
  close(): void;
  firstRef?(node: ViewRef): void;
}) {
  const items = () => props.sections.items(props.turnKey());
  return (
    <TocHeadingList
      turnKey={props.turnKey}
      items={items}
      firstRef={props.firstRef}
      active={() => props.sections.active(props.turnKey())}
      baseLevel={() => items().reduce((level, item) => Math.min(level, item.level), 6)}
      width={() => 236}
      availableHeight={() => windowSize().height * 0.65}
      floating
      select={(item) => {
        props.close();
        props.sections.select(props.turnKey(), item.id);
      }}
    />
  );
}

export function InlineSections(props: {
  turnKey(): string;
  sections: TurnSections;
  align?: 'start' | 'end';
  iconOnly?: boolean | (() => boolean);
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const open = signal(false);
  const terminal = () => theme().terminal;
  const touch = () => shared.isTouchIdiom();
  const align = props.align ?? 'start';
  const showIconOnly = () =>
    !terminal() &&
    (windowSize().height < 480 ||
      (typeof props.iconOnly === 'function' ? props.iconOnly() : Boolean(props.iconOnly)));
  const buttonHeight = () => (touch() ? 34 : 24);
  const triggerFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.states.press, bg);
    const selBg = resolveOpaqueLayer(t.states.selected, bg);
    if (t.terminal) {
      return resolveReadableToneAcross(t.colors.accentText, [bg, selBg], {
        dark: t.dark,
        highContrast: t.highContrast,
      });
    }
    return resolveReadableToneAcross(
      open() ? t.colors.text : t.colors.muted,
      [bg, hoverBg, pressBg, selBg],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <View
      style={{
        alignItems: align === 'end' ? 'flex-end' : 'flex-start',
        flexShrink: showIconOnly() ? 0 : 1,
        minWidth: 0,
      }}
    >
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => open.set(next)}
        onCancel={() => open.set(false)}
        placement="bottom"
        align={align}
        offset={6}
        margin={8}
        {...dropdownMotionConfig(theme(), 'bottom', align)}
        popupStyle={{ ...floatingSurfaceStyle(theme()), padding: 6 }}
        trigger={
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Table of contents')}
            tooltip={showIconOnly() ? <Tooltip content={tr('Table of contents')} /> : undefined}
            selected={open()}
            style={
              terminal()
                ? { padding: 8, minHeight: 0 }
                : showIconOnly()
                  ? {
                      width: buttonHeight(),
                      height: buttonHeight(),
                      minHeight: buttonHeight(),
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }
                  : {
                      height: buttonHeight(),
                      minHeight: buttonHeight(),
                      paddingHorizontal: touch() ? 10 : 8,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                      maxWidth: '100%',
                    }
            }
            focusVisibleStyle={terminal() ? undefined : resolveFocusRingStyle(theme())}
          >
            <If when={!terminal()}>
              <Icon name="inspector" size={touch() ? 14 : 12} color={triggerFg()} />
            </If>
            <If when={!showIconOnly()}>
              <Text
                style={[
                  {
                    fontSize: FONT_SIZES.secondary,
                    lineHeight: terminal() ? 16 : 20,
                    color: triggerFg(),
                    flexShrink: 1,
                    minWidth: 0,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {tr('Table of contents')}
              </Text>
            </If>
          </Button>
        }
      >
        <SectionList
          turnKey={props.turnKey}
          sections={props.sections}
          close={() => open.set(false)}
        />
      </Popover>
    </View>
  );
}

function CompactTocRail(props: {
  readonly turnKey: () => string | null;
  readonly items: () => readonly TocHeadingItem[];
  readonly active: () => string | null;
  readonly baseLevel: () => number;
  readonly availableHeight: () => number;
  readonly railLeft: () => number;
  readonly popoverWidth: () => number;
  readonly select: (item: TocHeadingItem) => void;
}) {
  const mode = signal<'closed' | 'hover' | 'pinned'>('closed');
  let closeTimer: ReturnType<typeof setTimeout> | undefined;

  const clearClose = () => {
    if (closeTimer !== undefined) {
      clearTimeout(closeTimer);
      closeTimer = undefined;
    }
  };
  const scheduleHoverClose = () => {
    clearClose();
    if (mode() !== 'hover') return;
    closeTimer = setTimeout(() => {
      closeTimer = undefined;
      if (mode() === 'hover') mode.set('closed');
    }, RAIL_HOVER_CLOSE_MS);
  };
  cleanup(clearClose);

  const visibleMarks = computed(() => {
    const all = props.items();
    if (all.length <= MAX_RAIL_MARKS) return all;
    const activeIdx = Math.max(
      0,
      all.findIndex((item) => item.id === props.active()),
    );
    const half = Math.floor(MAX_RAIL_MARKS / 2);
    const start = Math.max(0, Math.min(all.length - MAX_RAIL_MARKS, activeIdx - half));
    return all.slice(start, start + MAX_RAIL_MARKS);
  });

  return (
    <View
      style={[
        {
          marginLeft: props.railLeft(),
          justifyContent: 'center',
        },
        { pointerEvents: 'box-none' },
      ]}
    >
      <Popover
        open={mode() !== 'closed'}
        {...dropdownMotionConfig(useResolvedTheme(), 'right', 'center')}
        onOpenChange={({ reason }) => {
          if (reason !== 'triggerPress') return;
          clearClose();
          mode.set(mode() === 'pinned' ? 'closed' : 'pinned');
        }}
        // Pinning a hover preview keeps it open despite the trigger's close request.
        // A subsequent dismissal is a distinct gesture, even with the same requested value.
        onCancel={() => {
          clearClose();
          mode.set('closed');
        }}
        closeOnEscape
        closeOnPressOutside
        placement="right"
        align="center"
        offset={8}
        popupStyle={{ ...floatingSurfaceStyle(useResolvedTheme()), padding: 6 }}
        trigger={
          <Button
            emphasis="quiet"
            testID="markdown-toc-rail"
            accessibilityLabel={tr('Table of contents')}
            selected={mode() === 'pinned'}
            onMouseEnter={() => {
              clearClose();
              if (mode() === 'closed') mode.set('hover');
            }}
            onMouseLeave={scheduleHoverClose}
            style={{
              width: RAIL_WIDTH,
              minHeight: 0,
              flexDirection: 'column',
              paddingVertical: 8,
              paddingHorizontal: 4,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : resolveThemeNominalRadius(useResolvedTheme(), 6),
              alignItems: 'flex-start',
              justifyContent: 'center',
              gap: 6,
            }}
            focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
          >
            <Each of={visibleMarks()} key={(item) => item.id}>
              {(item) => {
                const isActive = () => props.active() === item().id;
                const width = () => {
                  const depth = Math.min(2, Math.max(0, item().level - props.baseLevel()));
                  return MARK_WIDTHS[depth] ?? 5;
                };
                return (
                  <View
                    accessibilityElementsHidden
                    style={[
                      {
                        width: isActive() ? 12 : width(),
                        height: 2,
                        borderRadius: 1,
                        backgroundColor: isActive()
                          ? useResolvedTheme().colors.text
                          : useResolvedTheme().colors.secondary,
                        opacity: isActive() ? 1 : 0.38,
                      },
                      { pointerEvents: 'none' },
                    ]}
                  />
                );
              }}
            </Each>
          </Button>
        }
      >
        <View
          testID="markdown-toc-popover"
          onMouseEnter={clearClose}
          onMouseLeave={scheduleHoverClose}
        >
          <TocHeadingList
            turnKey={props.turnKey}
            items={props.items}
            active={props.active}
            baseLevel={props.baseLevel}
            width={() => props.popoverWidth() - 12}
            availableHeight={props.availableHeight}
            floating
            select={(item) => {
              clearClose();
              mode.set('closed');
              props.select(item);
            }}
          />
        </View>
      </Popover>
    </View>
  );
}

export function MarkdownToc(props: {
  readonly turnKey: () => string | null;
  readonly items: () => readonly TocHeadingItem[];
  readonly active: () => string | null;
  readonly mode: () => TocLayoutMode;
  readonly select: (item: TocHeadingItem) => void;
}) {
  const height = signal(0);
  const baseLevel = computed(() => {
    let min = 6;
    for (const item of props.items()) {
      if (item.level < min) min = item.level;
    }
    return min;
  });

  return (
    <If when={props.items().length > 0 && props.mode().kind !== 'hidden'}>
      <View
        testID="markdown-toc"
        onLayout={({ bounds }) => height.set(bounds.size.height)}
        style={[{ height: '100%', justifyContent: 'center' }, { pointerEvents: 'box-none' }]}
      >
        <If
          when={props.mode().kind === 'docked'}
          else={
            <CompactTocRail
              turnKey={props.turnKey}
              items={props.items}
              active={props.active}
              baseLevel={baseLevel}
              availableHeight={height}
              railLeft={() => {
                const m = props.mode();
                return m.kind === 'compact' ? m.railLeft : 4;
              }}
              popoverWidth={() => {
                const m = props.mode();
                return m.kind === 'compact' ? m.popoverWidth : 220;
              }}
              select={props.select}
            />
          }
        >
          <View
            style={{
              marginLeft: (() => {
                const m = props.mode();
                return m.kind === 'docked' ? m.left : 12;
              })(),
            }}
          >
            <TocHeadingList
              turnKey={props.turnKey}
              items={props.items}
              active={props.active}
              baseLevel={baseLevel}
              width={() => {
                const m = props.mode();
                return m.kind === 'docked' ? m.width : 180;
              }}
              availableHeight={height}
              floating={false}
              select={props.select}
            />
          </View>
        </If>
      </View>
    </If>
  );
}
