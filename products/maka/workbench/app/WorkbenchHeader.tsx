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
  computed,
  keymap,
  platform,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
  type ViewRef,
} from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Menu,
  MenuItem,
  STATUS_DOT_RADIUS,
  STATUS_DOT_SIZE,
  Tooltip,
  darkBackground,
  dropdownMotionConfig,
  resolveControlStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveHeaderControlStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { BakaComputer, BakaMemberStrip, BakaTaskActions } from './BakaTaskHeader';
import { useBakaNavigation } from './bakaNavigation';
import {
  controlsLeft,
  headerInsets,
  headerShowsSidebarToggle,
  inlineTitleBar,
  PANEL_HEADER_HEIGHT,
  sidebarShortcut,
  sidebarToggleSize,
  stageShortcut,
  TITLE_BAR_HEIGHT,
  topChromeBar,
  windowDrag,
} from './chrome';
import { Icon } from './Icon';
import { isRtlLayout, tr } from './locale';
import { CONTROL_RADIUS } from './sideCardLayout';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const shortcutLabel = (label: string, keystroke: string) => `${label} · ${keymap.label(keystroke)}`;
const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

export type BrowserHeader = {
  navigationDocked: boolean;
  previewDocked: boolean;
  expanded: boolean;
  hidden: boolean;
  toggle(): void;
  /** Drives the collapsed sidebar's desktop hover-peek. */
  sidebarHover?(entered: boolean, unmounted?: boolean): void;
  /** A pane beside another closes from its header instead of toggling the browser. */
  close?(): void;
};

/** Position the toggle from the window controls in every sidebar state. `pin` is set while the
 * sidebar floats on hover, and pressing the toggle docks it there. */
export function SidebarTitleRow(props: {
  toggle(): void;
  pin?: (() => void) | undefined;
  hover?: ((entered: boolean, unmounted?: boolean) => void) | undefined;
}) {
  return (
    <View
      desktop={windowDrag}
      style={{
        height: TITLE_BAR_HEIGHT,
        flexDirection: 'row',
        alignItems: 'center',
        flexShrink: 0,
        // Sits at x=12 inside the sidebar; match the collapsed header at max(16, L) on frame 0
        // without waiting for nsh/base TitleBar's async measure() round-trip.
        paddingLeft: Math.max(4, controlsLeft(true) - 12),
      }}
    >
      <SidebarToggle
        surface="canvas"
        expanded={!props.pin}
        toggle={props.pin ?? props.toggle}
        hover={props.pin ? undefined : props.hover}
      />
    </View>
  );
}

/** Shows or hides the session browser; its icon previews the change on hover. */
export function SidebarToggle(props: {
  surface?: 'canvas' | 'panel';
  menu?: boolean;
  buttonRef?: (node: ViewRef) => void;
  expanded: boolean;
  toggle(): void;
  hover?: ((entered: boolean, unmounted?: boolean) => void) | undefined;
}) {
  const theme = () => useResolvedTheme();
  const size = () => sidebarToggleSize();
  const label = () =>
    props.expanded ? tr('Collapse session browser') : tr('Expand session browser');
  let hovered = false;
  const setHovered = (entered: boolean) => {
    if (hovered === entered) return;
    hovered = entered;
    props.hover?.(entered);
  };
  // NSH skips onMouseLeave when a hovered node is removed; notify the core so hover state stays true.
  cleanup(() => {
    if (!hovered) return;
    hovered = false;
    props.hover?.(false, true);
  });
  const hostSurface = () => props.surface ?? ('canvas' as const);
  const iconColor = () => {
    const t = theme();
    const surface = t.surfaces[hostSurface()];
    if (t.terminal) return t.colors.secondary;
    const hoverBg = resolveOpaqueLayer(surface.states.hover, surface.background);
    const pressBg = resolveOpaqueLayer(surface.states.press, surface.background);
    return resolveReadableToneAcross(
      surface.foregrounds.muted,
      [surface.background, hoverBg, pressBg],
      { dark: darkBackground(surface.background), highContrast: t.highContrast },
    );
  };
  return (
    <Button
      class="group/sidebar-toggle"
      surface={hostSurface()}
      emphasis="quiet"
      pressScale="icon"
      ref={(node) => props.buttonRef?.(node)}
      testID="sidebar-toggle"
      expanded={props.expanded}
      onPress={props.toggle}
      onMouseEnter={props.hover ? () => setHovered(true) : undefined}
      onMouseLeave={props.hover ? () => setHovered(false) : undefined}
      accessibilityLabel={label()}
      tooltip={
        <Tooltip
          placement="bottom"
          content={theme().terminal ? label() : shortcutLabel(label(), sidebarShortcut)}
        />
      }
      style={{
        ...resolveControlStyle(theme(), { touch: isTouchIdiom(), radius: CONTROL_RADIUS }),
        width: size(),
        minHeight: size(),
        height: size(),
        paddingHorizontal: 0,
        paddingVertical: 0,
        alignItems: 'center',
      }}
      hoverStyle={
        theme().terminal
          ? { backgroundColor: theme().colors.surface }
          : { backgroundColor: theme().surfaces[hostSurface()].states.hover }
      }
      activeStyle={{ backgroundColor: theme().surfaces[hostSurface()].states.press }}
      focusStyle={theme().terminal ? { backgroundColor: theme().colors.raised } : undefined}
    >
      <View
        accessibilityElementsHidden
        style={[{ width: 18, height: 18 }, { pointerEvents: 'none' }]}
      >
        <View class="group-hover/sidebar-toggle:opacity-0">
          <Icon
            name={props.menu && props.expanded ? 'close' : 'sidebar'}
            size={18}
            color={iconColor()}
          />
        </View>
        <View
          class="opacity-0 group-hover/sidebar-toggle:opacity-100"
          style={{ position: 'absolute', left: 0, top: 0 }}
        >
          <Icon
            name={
              props.menu && props.expanded
                ? 'close'
                : props.expanded
                  ? 'sidebarCollapse'
                  : 'sidebarExpand'
            }
            size={18}
            color={iconColor()}
          />
        </View>
      </View>
    </Button>
  );
}

function PanelToggle(props: {
  testID: string;
  open: boolean;
  toggle(): void;
  filesOpener?(node: ViewRef): void;
  size: number;
  label: string;
  hint?: string;
  dot?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const iconColor = () => {
    const t = theme();
    if (props.open) return t.surfaces.group.foregrounds.text;
    const panel = t.surfaces.panel;
    return resolveReadableToneAcross(
      panel.foregrounds.muted,
      [
        panel.background,
        resolveOpaqueLayer(panel.states.hover, panel.background),
        resolveOpaqueLayer(panel.states.press, panel.background),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <Button
      class="group/stage-toggle"
      emphasis={props.open ? 'bare' : 'quiet'}
      pressScale="icon"
      ref={(node) => props.filesOpener?.(node)}
      testID={props.testID}
      expanded={props.open}
      accessibilityLabel={props.label}
      tooltip={<Tooltip placement="bottom" content={props.hint ?? props.label} />}
      selected={props.open}
      onPress={props.toggle}
      style={{
        ...resolveControlStyle(theme(), { touch: isTouchIdiom(), radius: CONTROL_RADIUS }),
        width: props.size,
        height: props.size,
        minHeight: props.size,
        flexShrink: 0,
        paddingHorizontal: 0,
        paddingVertical: 0,
        alignItems: 'center',
        backgroundColor: props.open ? theme().surfaces.group.background : 'transparent',
        ...(props.open
          ? { borderWidth: theme().geometry.lineWidth, borderColor: theme().colors.lineSoft }
          : {}),
      }}
      hoverStyle={
        props.open
          ? { backgroundColor: theme().surfaces.group.filledStates.hover }
          : { backgroundColor: theme().surfaces.panel.states.hover }
      }
      activeStyle={
        props.open
          ? { backgroundColor: theme().surfaces.group.filledStates.press }
          : { backgroundColor: theme().surfaces.panel.states.press }
      }
    >
      <View
        accessibilityElementsHidden
        style={[
          { width: 18, height: 18, transform: isRtlLayout() ? [{ scaleX: -1 }] : [] },
          { pointerEvents: 'none' },
        ]}
      >
        <View class="group-hover/stage-toggle:opacity-0">
          <Icon name="panelRight" size={18} color={iconColor()} filled={props.open} />
        </View>
        <View
          class="opacity-0 group-hover/stage-toggle:opacity-100"
          style={{ position: 'absolute', left: 0, top: 0 }}
        >
          <Icon
            name={props.open ? 'panelRightClose' : 'panelRightOpen'}
            size={18}
            color={iconColor()}
            filled={props.open}
          />
        </View>
      </View>
      <If when={props.dot}>
        <View
          testID="baka-panel-dot"
          style={{
            position: 'absolute',
            end: 3,
            top: 3,
            width: STATUS_DOT_SIZE,
            height: STATUS_DOT_SIZE,
            borderRadius: STATUS_DOT_RADIUS,
            backgroundColor: theme().colors.accent,
            pointerEvents: 'none',
          }}
        />
      </If>
    </Button>
  );
}

/**
 * A pane's header. On the desktop it is the content panel's first row, 32
 * points high, so with the panel's top inset its center line is the window
 * controls' (`TITLE_BAR_HEIGHT`).
 */
export function Header(props: {
  title: string;
  /** Replaces the plain title text when a conversation shows a breadcrumb switcher. */
  titleSlot?: JSX.Element;
  backToChat?(): void;
  subtitle?: string;
  workspace?: string;
  /** The command palette, which the terminal's header opens; the desktop's is in the menu bar. */
  commands(): void;
  browser: BrowserHeader;
  files?(): void;
  toggleFiles?(): void;
  filesOpen?: boolean;
  filesOpener?(node: ViewRef): void;
  changes?(): void;
  role?: { name: string; open(): void };
  /** Toggles the right-hand session context inspector card (left of Chat / Trajectory). */
  inspector?: { open: boolean; toggle(): void };
  /** Proactively opens or closes the right-hand workspace stage pane. */
  stage?: { open: boolean; toggle(): void };
  /** Extra controls for this conversation, before the header's view switcher. */
  actions?: JSX.Element;
  views?: JSX.Element;
  /** Extra MenuItem entries folded into the narrow-viewport overflow menu. */
  overflowItems?: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const bakaNavigation = useBakaNavigation();
  const work = bakaNavigation?.work;
  const taskView = () => !props.browser.close && work?.active();
  const task = computed(() => {
    const ref = work?.selected();
    return ref && taskView() ? work!.itemFor(ref) : undefined;
  });
  const desktop = () => !theme().terminal;
  const compact = () => windowSize().height < 480;
  const narrow = signal(false);
  const toolsWidth = signal(0);
  const largeControls = () => isTouchIdiom() || windowSize().width < 640;
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const iconStyle = (size = largeControls() ? 36 : 28) => ({
    ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
    width: size,
    height: size,
    minHeight: size,
    flexShrink: 0,
    paddingHorizontal: 0,
    paddingVertical: 0,
    alignItems: 'center' as const,
  });
  const titleStyle = () => ({
    ...(narrow() || !desktop() ? { flex: 1 } : {}),
    flexShrink: 1,
    minWidth: 0,
    overflow: 'hidden' as const,
  });
  const hasOverflow = () =>
    Boolean(
      props.files ||
        props.role ||
        props.inspector !== undefined ||
        props.overflowItems !== undefined,
    );
  const workspaceName = () => {
    const path = props.workspace;
    if (!path) return tr('Files');
    return (
      path
        .split(path.startsWith('/') ? '/' : /[\\/]/)
        .filter(Boolean)
        .at(-1) || path
    );
  };
  const toggle = () => !desktop() && headerShowsSidebarToggle(props.browser);
  const panelMuted = () => {
    const t = theme();
    const panel = t.surfaces.panel;
    return resolveReadableToneAcross(
      panel.foregrounds.muted,
      [
        panel.background,
        resolveOpaqueLayer(panel.states.hover, panel.background),
        resolveOpaqueLayer(panel.states.press, panel.background),
        resolveOpaqueLayer(panel.states.selected, panel.background),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const panelSecondary = () => {
    const t = theme();
    const panel = t.surfaces.panel;
    return resolveReadableToneAcross(
      panel.foregrounds.secondary,
      [
        panel.background,
        resolveOpaqueLayer(panel.states.hover, panel.background),
        resolveOpaqueLayer(panel.states.press, panel.background),
        resolveOpaqueLayer(panel.states.selected, panel.background),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const bar = (
    <View
      onLayout={({ bounds }) => narrow.set(desktop() && bounds.size.width < 640)}
      accessibilityElementsHidden={props.browser.hidden}
      desktop={inlineTitleBar ? windowDrag : undefined}
      style={{
        opacity: props.browser.hidden ? 0 : 1,
        flexDirection: 'row',
        alignItems: 'center',
        paddingLeft: 16,
        paddingRight: desktop() ? 8 : 16,
        ...headerInsets(
          !props.browser.navigationDocked && !props.browser.close,
          !props.browser.previewDocked,
        ),
        height: desktop()
          ? largeControls()
            ? 44
            : topChromeBar
              ? PANEL_HEADER_HEIGHT
              : 32
          : compact()
            ? 32
            : 48,
        gap: desktop() ? 4 : 8,
        borderBottomWidth: desktop() ? 0 : 1,
        borderBottomColor: theme().colors.line,
        pointerEvents: props.browser.hidden ? 'none' : 'auto',
      }}
    >
      <If when={toggle()}>
        <SidebarToggle
          surface="panel"
          expanded={props.browser.expanded}
          toggle={props.browser.toggle}
          hover={props.browser.sidebarHover}
        />
      </If>
      <If when={!desktop()}>
        <Button
          emphasis="quiet"
          onPress={props.commands}
          accessibilityLabel={tr('Open commands')}
          tooltip={<Tooltip placement="bottom" content={shortcutLabel(tr('Commands'), 'mod+p')} />}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            width: 32,
            paddingHorizontal: 8,
            alignItems: 'center',
          }}
          hoverStyle={{ backgroundColor: theme().colors.surface }}
          focusStyle={{ backgroundColor: theme().colors.raised }}
          activeStyle={{ backgroundColor: theme().colors.pressed }}
        >
          <Icon name="command" color={theme().colors.secondary} />
        </Button>
      </If>
      <If when={desktop() && props.backToChat}>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Back to chat')}
          onPress={() => props.backToChat?.()}
          style={{
            ...resolveHeaderControlStyle(theme(), { touch: isTouchIdiom() }),
            flexDirection: 'row',
            gap: 4,
            alignItems: 'center',
          }}
        >
          <Icon name="back" size={16} color={panelSecondary()} />
          <Text style={{ ...captionStyle(), color: theme().colors.text }}>
            {tr('Back to chat')}
          </Text>
        </Button>
      </If>
      <If
        when={desktop() && !props.backToChat && taskView() && (work!.selected() === null || task())}
      >
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Back to Baka')}
          tooltip={<Tooltip placement="bottom" content={tr('Back to Baka')} />}
          disabled={!work!.online(work!.managerRootId())}
          onPress={() => work!.openBaka()}
          style={{
            ...iconStyle(),
            width: 'auto',
            flexDirection: 'row',
            paddingHorizontal: 6,
            gap: 4,
          }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="back" size={16} color={panelSecondary()} />
          <Text style={{ ...captionStyle(), color: panelSecondary() }}>{tr('Baka')}</Text>
        </Button>
      </If>
      <If
        when={!task() && Boolean(props.titleSlot)}
        else={
          <Text
            style={[
              {
                ...titleStyle(),
                color: theme().colors.text,
                fontWeight: desktop() ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.medium,
              },
              singleLineText,
            ]}
          >
            {task()?.title ??
              (taskView() && work!.selected() === null ? tr('New task') : props.title)}
          </Text>
        }
      >
        <View style={titleStyle()}>{props.titleSlot}</View>
      </If>
      <If when={Boolean(props.subtitle) && !narrow()}>
        <Text
          style={[
            {
              ...captionStyle(),
              color: panelMuted(),
              flexShrink: 2,
              minWidth: 0,
              marginLeft: 6,
            },
            singleLineText,
          ]}
        >
          {props.subtitle}
        </Text>
      </If>
      <If when={!narrow() && props.files && (!desktop() || Boolean(props.workspace))}>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Browse workspace files')}
          tooltip={
            <Tooltip placement="bottom" content={props.workspace || tr('Browse workspace files')} />
          }
          selected={Boolean(props.filesOpen)}
          ref={(node) => {
            if (!props.stage || props.browser.close) props.filesOpener?.(node);
          }}
          onPress={props.toggleFiles ?? props.files!}
          style={{
            ...resolveHeaderControlStyle(theme(), { touch: isTouchIdiom() }),
            ...(desktop()
              ? {
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 7,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 8),
                  backgroundColor: props.filesOpen
                    ? theme().surfaces.panel.states.selected
                    : 'transparent',
                  borderWidth: 0,
                }
              : props.filesOpen
                ? { backgroundColor: theme().surfaces.panel.states.selected }
                : {}),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop() ? 5 : 8,
            maxWidth: desktop() ? 180 : 240,
            minWidth: desktop() ? 30 : 0,
            ...(desktop() ? { overflow: 'hidden' as const } : {}),
            flexShrink: desktop() ? 2 : 1,
          }}
          hoverStyle={
            desktop()
              ? {
                  backgroundColor: props.filesOpen
                    ? theme().surfaces.panel.states.selected
                    : theme().surfaces.panel.states.hover,
                }
              : { backgroundColor: theme().colors.surface }
          }
          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
          focusStyle={
            desktop() ? resolveFocusRingStyle(theme()) : { backgroundColor: theme().colors.raised }
          }
        >
          <Icon
            name="folder"
            color={
              props.filesOpen ? theme().colors.text : desktop() ? panelMuted() : panelSecondary()
            }
            size={desktop() ? 13 : 16}
          />
          <Text
            style={[
              {
                fontSize: desktop() ? FONT_SIZES.small : FONT_SIZES.secondary,
                lineHeight: 16,
                color: props.filesOpen ? theme().colors.text : panelSecondary(),
                minWidth: 0,
                flexShrink: 1,
              },
              singleLineText,
            ]}
          >
            {workspaceName()}
          </Text>
        </Button>
      </If>
      <If when={!narrow() && props.role}>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Applied role')}
          tooltip={
            <Tooltip placement="bottom" content={`${tr('Applied role')}: ${props.role!.name}`} />
          }
          onPress={() => props.role?.open()}
          style={{
            ...resolveHeaderControlStyle(theme(), { touch: isTouchIdiom() }),
            flexDirection: 'row',
            alignItems: 'center',
            gap: desktop() ? 4 : 6,
            maxWidth: 200,
            minWidth: 0,
            overflow: 'hidden',
            flexShrink: 2,
          }}
          hoverStyle={
            desktop()
              ? { backgroundColor: theme().surfaces.panel.states.hover }
              : { backgroundColor: theme().colors.surface }
          }
          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
          focusStyle={desktop() ? undefined : { backgroundColor: theme().colors.raised }}
        >
          <Icon
            name="bot"
            color={desktop() ? panelMuted() : panelSecondary()}
            size={desktop() ? 14 : 16}
          />
          <Text
            style={[
              {
                ...captionStyle(),
                color: panelSecondary(),
                minWidth: 0,
                flexShrink: 1,
              },
              singleLineText,
            ]}
          >
            {props.role!.name}
          </Text>
        </Button>
      </If>
      <If when={desktop() && !narrow()}>
        <View style={{ flex: 1 }} />
      </If>
      <If when={desktop() && !props.browser.close}>{bakaNavigation?.board()}</If>
      <If when={taskView() && work!.draftRootId()}>
        <BakaComputer work={work!} rootId={work!.draftRootId()!} />
      </If>
      <If when={task()}>
        <BakaTaskActions work={work!} item={() => task()!} />
      </If>
      <If when={!task() && Boolean(props.actions)}>
        <View style={{ minWidth: 0, flexShrink: 1, overflow: 'hidden' }}>{props.actions}</View>
      </If>
      {/* Newly mounted controls start at their final frame in NSH. Anchor them to the moving toggle. */}
      <View style={{ width: 0, marginStart: toolsWidth(), alignSelf: 'stretch' }}>
        <View
          onLayout={({ bounds }) => toolsWidth.set(bounds.size.width)}
          style={{
            position: 'absolute',
            end: 0,
            top: 0,
            bottom: 0,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
          }}
        >
          <If when={narrow() && hasOverflow()}>
            <Menu
              offset={6}
              margin={8}
              {...dropdownMotionConfig(theme(), 'bottom', 'end')}
              popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 180 }}
              trigger={
                <Button emphasis="quiet" accessibilityLabel={tr('More')} style={iconStyle()}>
                  <Icon name="more" size={16} color={panelSecondary()} />
                </Button>
              }
            >
              {props.overflowItems}
              <If when={props.files && Boolean(props.workspace)}>
                <MenuItem label={tr('Browse workspace files')} onSelect={() => props.files?.()} />
              </If>
              <If when={props.role}>
                <MenuItem
                  label={`${tr('Applied role')}: ${props.role!.name}`}
                  onSelect={() => props.role?.open()}
                />
              </If>
              <If when={props.inspector !== undefined}>
                <MenuItem
                  label={tr('Toggle session details')}
                  onSelect={() => props.inspector?.toggle()}
                />
              </If>
            </Menu>
          </If>
          <If when={desktop() && !narrow() && props.inspector !== undefined}>
            <Button
              emphasis={props.inspector!.open ? 'bare' : 'quiet'}
              pressScale="icon"
              accessibilityLabel={tr('Toggle session details')}
              tooltip={<Tooltip placement="bottom" content={tr('Toggle session details')} />}
              selected={props.inspector!.open}
              onPress={props.inspector!.toggle}
              style={{
                ...iconStyle(28),
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                backgroundColor: props.inspector!.open
                  ? theme().surfaces.group.background
                  : 'transparent',
                ...(props.inspector!.open
                  ? {
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }
                  : {}),
              }}
              hoverStyle={
                props.inspector!.open
                  ? { backgroundColor: theme().surfaces.group.filledStates.hover }
                  : { backgroundColor: theme().surfaces.panel.states.hover }
              }
              activeStyle={
                props.inspector!.open
                  ? { backgroundColor: theme().surfaces.group.filledStates.press }
                  : { backgroundColor: theme().surfaces.panel.states.press }
              }
            >
              <Icon
                name="inspector"
                size={15}
                color={
                  props.inspector!.open ? theme().surfaces.group.foregrounds.text : panelMuted()
                }
                filled={props.inspector!.open}
              />
            </Button>
          </If>
          <If when={!narrow()}>{props.views}</If>
        </View>
      </View>
      <If when={desktop() && props.stage !== undefined && !props.browser.close}>
        <PanelToggle
          testID="stage-toggle"
          open={props.stage!.open}
          toggle={props.stage!.toggle}
          filesOpener={props.filesOpener}
          size={Math.min(sidebarToggleSize(), PANEL_HEADER_HEIGHT)}
          label={tr('Toggle workspace pane')}
          hint={shortcutLabel(tr('Toggle workspace pane'), stageShortcut)}
        />
      </If>
      <If when={props.browser.close}>
        <Button
          emphasis="quiet"
          pressScale="icon"
          onPress={props.browser.close}
          accessibilityLabel={tr('Close side pane')}
          tooltip={<Tooltip placement="bottom" content={tr('Close side pane')} />}
          style={iconStyle(isTouchIdiom() ? 36 : 32)}
          hoverStyle={
            desktop()
              ? { backgroundColor: theme().surfaces.panel.states.hover }
              : { backgroundColor: theme().colors.surface }
          }
          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
          focusStyle={desktop() ? undefined : { backgroundColor: theme().colors.raised }}
        >
          <Icon name="close" color={desktop() ? panelMuted() : panelSecondary()} />
        </Button>
      </If>
    </View>
  );
  return (
    <>
      {bar}
      <If when={task()}>
        <BakaMemberStrip work={work!} item={() => task()!} />
      </If>
    </>
  );
}
