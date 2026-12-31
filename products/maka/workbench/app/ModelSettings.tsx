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
  createAnimatedValue,
  Easing,
  effect,
  inputAction,
  keyboardFrame,
  keymap,
  platform,
  reduceMotion,
  safeArea,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type InputRef,
  type ViewRef,
  type Signal,
  type JSX,
} from 'nsh';
import { TitleBar } from 'nsh/base';
import { supportsRealtime } from './bakaRealtime';
import { supportsDictation } from './dictationPreferences';
import type {
  UiContext,
  UiContributionRef,
  UiHost,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolsSettings,
  quickToolView,
  type ConnectionsIntent,
  type OpenConnectionsOptions,
  type SettingsPageInput,
  type SettingsPageNavigation,
  type SettingsRoute,
  type SettingsViewInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { sameValue } from '../../../../plugins/shared/value';
import type { SettingsOperations } from './settingsOperations';
import { contributionTitle } from './plugins/context';
import { Icon } from './Icon';
import { tr } from './locale';
import { readingPlace } from './readingPlace';
import {
  inlineTitleBar,
  PANEL_INSET,
  panelTopInset,
  sidebarIconSize,
  sidebarRowHeight,
  TITLE_BAR_HEIGHT,
  topChromeBar,
  usableWidth,
  windowDrag,
} from './chrome';
import {
  BROWSER_MAX,
  BROWSER_MIN,
  CONTROL_RADIUS,
  DEFAULT_SIDEBAR_WIDTH,
  insetLayout,
  PAGE_RADIUS,
} from './sideCardLayout';
import { InlineCallout } from './Feedback';
import { hasOpenModalSurface } from './ModalDialog';
import { toast } from './toastStore';
import {
  SettingsAnchorHighlightProvider,
  SettingsAnchorProvider,
  SettingsReadingPlaceProvider,
  type AnchorRequest,
} from './SettingsAnchor';
import {
  CHANNELS_SETTINGS_ID,
  encodeChannelSearchTarget,
  isChannelSettingsContribution,
} from './channelSettingsCore';
import { parseImportSettingsPage } from './importConversationCore';
import { groupSettingsPages, type SettingsSectionGroupId } from './settingsPageOrder';
import { filterSettings, resolveSettingsPage, type SearchDestination } from './settingsSearch';
import { hasSystemPermissionsPage } from './systemPermissionsCore';
import {
  SettingsSearch,
  SettingsButton,
  SettingsDraftFocusProvider,
  SettingsWideProvider,
  settingsColumnStyle,
  settingsColumnWidth,
  settingsGutter,
  settingsHeaderInset,
  settingsWideColumnWidth,
} from './SettingsPage';
import {
  alphaHex,
  Button,
  contrast,
  FONT_SIZES,
  FONT_WEIGHTS,
  layeredColor,
  lookRadius,
  PILL,
  resolveDisabledStyle,
  resolveSegmentedThumbStyle,
  stateOverlayAlpha,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

const SIDEBAR_SHEET_MIN_CONTRAST = 1.07;

const modelSidebarUsesSheet = () => {
  const theme = useResolvedTheme();
  return (
    !theme.terminal &&
    contrast(theme.surfaces.sheet.background, theme.surfaces.canvas.background) >=
      SIDEBAR_SHEET_MIN_CONTRAST
  );
};

const modelSidebarSelectedRowStyle = () => {
  const theme = useResolvedTheme();
  if (theme.terminal) return { backgroundColor: theme.colors.raised };
  if (!modelSidebarUsesSheet()) {
    const ink = (a: number) => `${theme.colors.text}${alphaHex(a)}`;
    return {
      backgroundColor: ink(stateOverlayAlpha('selected', theme.dark, theme.highContrast)),
      boxShadow: `inset 0 0 0 1px ${theme.highContrast ? theme.colors.line : ink(theme.dark ? 0.06 : 0.055)}`,
    };
  }
  return resolveSegmentedThumbStyle(theme);
};

const modelSidebarLabelStyle = () => {
  const theme = useResolvedTheme();
  return theme.terminal
    ? { fontSize: theme.typography.fontSizes.secondary, lineHeight: 16 }
    : {
        fontSize: theme.typography.fontSizes.secondary,
        lineHeight: 18,
        transform: [{ translateY: -0.5 }],
      };
};

const modelControlStyle = () => {
  const theme = useResolvedTheme();
  const touch = useUiShared().isTouchIdiom();
  return {
    minHeight: touch ? 36 : 32,
    paddingHorizontal: 10,
    paddingVertical: theme.terminal ? 8 : 6,
    borderRadius: theme.terminal ? lookRadius(theme.look, 8) : lookRadius(theme.look, PILL),
    justifyContent: 'center' as const,
  };
};

const modelDisabledStyle = () => resolveDisabledStyle(useResolvedTheme());

const sectionGroupLabel = (id: SettingsSectionGroupId) => {
  switch (id) {
    case 'application':
      return tr('Application');
    case 'agent':
      return tr('Agent');
    case 'connections':
      return tr('Connections');
  }
};

const sectionIcons: Partial<Record<string, Parameters<typeof Icon>[0]['name']>> = {
  general: 'settings',
  dictation: 'mic',
  bakaRealtime: 'baka',
  connections: 'cpu',
  memory: 'thinking',
  roles: 'baka',
  skills: 'book',
  mcp: 'link',
  'web-search': 'search',
  [CHANNELS_SETTINGS_ID]: 'conversation',
  network: 'globe',
  storage: 'folder',
  imports: 'download',
  'remote-access': 'inspector',
  plugins: 'app',
  'system-permissions': 'shield',
  [quickToolsSettings]: 'command',
};
type Registration = { key: string; value: SettingsPageNavigation<JSX.Element> };
type BackAction = { key: string | null; navigation: string | null };
const matches = (item: UiContributionRef, route: SettingsRoute | null) =>
  route !== null && item.id === route.id && sameValue(item.instance.instance, route.instance);

/** Subtle cross-slide when switching Settings sections or nested sub-pages; silent on mount. */
function SettingsPageTransition(props: {
  routeKey(): string;
  nested(): boolean;
  children: JSX.Element;
}) {
  const terminal = platform.idiom === 'terminal';
  if (terminal) return <View style={{ flex: 1, minHeight: 0 }}>{props.children}</View>;
  const progress = createAnimatedValue(1);
  const offset = signal(0);
  let lastKey = untracked(props.routeKey);
  let lastNested = untracked(props.nested);
  effect(() => {
    const nextKey = props.routeKey();
    const nextNested = props.nested();
    if (nextKey === lastKey) return;
    const dir = nextNested !== lastNested ? (nextNested ? 1 : -1) : 0;
    offset.set(dir * 8);
    lastKey = nextKey;
    lastNested = nextNested;
    if (reduceMotion()) {
      progress.stop();
      progress.set(1);
      return;
    }
    progress.stop();
    progress.set(0);
    void progress.timing(1, {
      duration: useResolvedTheme().motion.slide,
      easing: Easing.bezier(...useResolvedTheme().motion.easeCurve),
    });
  });
  cleanup(() => progress.stop());
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        opacity: progress,
        transform: [
          {
            translateX: progress.interpolate({
              inputRange: [0, 1],
              outputRange: [offset(), 0],
            }),
          },
        ],
      }}
    >
      {props.children}
    </View>
  );
}

// Page navigation is registered by the rendered contribution. The shell owns
// Escape navigation and the original journal; pages own their forms and unsaved drafts.
export function ModelSettings(props: {
  context: UiContext<UiHost, JSX.Element>;
  input: SettingsViewInput;
  route: Signal<SettingsRoute | null>;
  defaultRoute: SettingsRoute;
  operations: SettingsOperations;
  canManageHost(): Promise<boolean>;
}) {
  const runtime = props.context.runtime;
  const operations = props.operations;
  const navigation = signal<Registration | null>(null);
  const rail = () => windowSize().width >= 880 && windowSize().height >= 480;
  // A quick tool's own page sits under Quick tools, beside its commands, as in the launcher; Quick
  // tools sits in the Application group right after General.
  const quickTool = (item: UiContributionRef) =>
    runtime
      .contributions()
      .some(
        (tool) =>
          tool.declaration.kind === 'view' &&
          tool.declaration.contract === quickToolView.id &&
          sameValue(tool.instance.instance, item.instance.instance),
      );
  const management = signal<boolean | null>(null);
  effect(() => {
    management.set(null);
    if (!runtime.ready()) return;
    if (
      !runtime
        .settings()
        .some(
          (item) =>
            item.id === 'remote-access' &&
            sameValue(item.instance.instance, props.context.instance),
        )
    ) {
      management.set(false);
      return;
    }
    let current = true;
    void props.canManageHost().then(
      (allowed) => {
        if (current) management.set(allowed);
      },
      (error) => {
        if (!current) return;
        management.set(false);
        console.warn('Could not check Host management permission:', error);
      },
    );
    return () => {
      current = false;
    };
  });
  const groupedPages = computed(() => {
    const localTarget = props.input.isLocalTarget?.() ?? true;
    const shown = runtime
      .settings()
      .filter(
        (item) =>
          !quickTool(item) &&
          (item.id !== 'bakaRealtime' || (localTarget && supportsRealtime())) &&
          !isChannelSettingsContribution(item) &&
          (item.id !== 'remote-access' ||
            management() ||
            !sameValue(item.instance.instance, props.context.instance)) &&
          (localTarget ||
            (item.id !== 'system-permissions' && item.id !== 'dictation') ||
            !sameValue(item.instance.instance, props.context.instance)) &&
          (item.id !== 'dictation' ||
            !sameValue(item.instance.instance, props.context.instance) ||
            supportsDictation()) &&
          (item.id !== 'system-permissions' ||
            !sameValue(item.instance.instance, props.context.instance) ||
            hasSystemPermissionsPage(platform)),
      );
    return groupSettingsPages(shown, props.context.instance, quickToolsSettings);
  });
  const pages = computed(() => groupedPages().flatMap((group) => group.items));
  const contributed = computed(() => pages().find((item) => matches(item, props.route())));
  const page = () => {
    const registered = navigation();
    return registered && registered.key === contributed()?.key ? registered.value : null;
  };
  const busy = () => operations.navigationBusy() || (page()?.busy?.() ?? false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const pending = signal<SearchDestination | null>(null);
  effect(() => {
    if (!runtime.ready() || contributed()) return;
    const requested = props.route();
    if (requested?.id === 'remote-access' && management() === null) return;
    const channelMatch = requested
      ? runtime
          .settings()
          .find((item) => isChannelSettingsContribution(item) && matches(item, requested))
      : undefined;
    const channelsRoute: SettingsRoute = {
      instance: props.context.instance,
      id: CHANNELS_SETTINGS_ID,
    };
    const channelsPage = channelMatch
      ? (pages().find((item) => matches(item, channelsRoute)) ??
        pages().find((item) => item.id === CHANNELS_SETTINGS_ID))
      : undefined;
    if (channelMatch && channelsPage) {
      pending.set({
        page: channelsPage.key,
        id: encodeChannelSearchTarget(channelMatch.key, null),
        title: '',
        group: '',
        keywords: [],
      });
    }
    const fallback =
      channelsPage ??
      resolveSettingsPage(pages(), requested, (item) => matches(item, requested)) ??
      pages().find((item) => matches(item, props.defaultRoute)) ??
      pages()[0];
    props.route.set(fallback ? { instance: fallback.instance.instance, id: fallback.id } : null);
  });
  // The page may hold the exit behind a prompt, so the request is checked again when it runs.
  const leave = (next: () => void) => {
    if (hasOpenModalSurface()) return;
    const current = page();
    if (current?.leave) current.leave(next);
    else next();
  };
  if (props.input.attach) {
    cleanup(props.input.attach({ leave, busy }));
  }
  const choose = (request: { from: string | null; to: string }) => {
    const sameSection = request.from === request.to;
    const valid = () =>
      alive &&
      !busy() &&
      (contributed()?.key ?? null) === request.from &&
      (!sameSection || Boolean(page()?.nested() && page()?.returnToRoot));
    if (!valid()) return;
    leave(() => {
      if (sameSection) {
        const current = page();
        if (!valid() || !current?.nested() || !current.returnToRoot) return;
        if (!operations.pending().length) {
          operations.error.set('');
          operations.notice.set('');
        }
        anchor.set(null);
        pending.set(null);
        current.returnToRoot();
        return;
      }
      const target = pages().find((item) => item.key === request.to);
      if (!valid() || !target) return;
      if (!operations.pending().length) {
        operations.error.set('');
        operations.notice.set('');
      }
      if (target.id !== 'connections') connectionsIntent.set(null);
      anchor.set(null);
      pending.set(null);
      props.route.set({ instance: target.instance.instance, id: target.id });
    });
  };
  const connectionsIntent = signal<ConnectionsIntent | null>(null);
  const query = signal('');
  const composing = signal(false);
  const field = signal<InputRef | null>(null);
  const cursor = signal(0);
  const anchor = signal<AnchorRequest | null>(null);
  const highlight = (id: string) => anchor.set({ id, finish: () => anchor.set(null) });
  const setAnchorHighlight = (id: string | null) => (id ? highlight(id) : anchor.set(null));
  const initialAnchor = parseImportSettingsPage(props.input.page)
    ? undefined
    : props.input.page?.split('#')[1];
  const pendingInitialAnchor = signal<string | null>(initialAnchor ?? null);
  const resultNodes = new Map<string, ViewRef>();
  const catalog = computed(() =>
    pages().flatMap((item) => {
      const title = contributionTitle(item);
      const declared = item.declaration;
      const names =
        declared.kind === 'settings'
          ? [
              declared.title.fallback,
              ...Object.values(declared.title.translations ?? {}).filter(
                (name): name is string => typeof name === 'string',
              ),
            ]
          : [];
      const root = { page: item.key, id: null, title, group: '', keywords: [item.id, ...names] };
      return [
        root,
        ...(runtime.settingsSearch?.(item) ?? []).map((child) => ({
          ...child,
          page: item.key,
          group: child.group ?? title,
          keywords: [...child.keywords, ...names],
        })),
      ];
    }),
  );
  const results = computed(() => (query().trim() ? filterSettings(catalog(), query()) : []));
  const resultKey = (row: SearchDestination) => JSON.stringify([row.page, row.id]);
  const activeResult = () => results()[Math.min(cursor(), results().length - 1)];
  const clearSearch = () => {
    query.set('');
    cursor.set(0);
    field()?.blur();
  };
  const jump = (row: SearchDestination | undefined) => {
    if (!row || busy() || composing() || hasOpenModalSurface()) return;
    const from = contributed()?.key;
    clearSearch();
    leave(() => {
      const target = pages().find((item) => item.key === row.page);
      if (!alive || busy() || !target || contributed()?.key !== from) return;
      anchor.set(null);
      props.route.set({ instance: target.instance.instance, id: target.id });
      pending.set(row);
    });
  };
  effect(() => {
    const initial = pendingInitialAnchor();
    const registration = navigation();
    if (!initial || !registration || registration.key !== contributed()?.key) return;
    untracked(() => {
      pendingInitialAnchor.set(null);
      const id = registration.value.revealTarget
        ? registration.value.revealTarget(initial)
        : initial;
      if (id) highlight(id);
    });
  });
  effect(() => {
    const row = pending();
    const registration = navigation();
    if (!row || contributed()?.key !== row.page || registration?.key !== row.page) return;
    untracked(() => {
      pending.set(null);
      if (registration.value.nested()) registration.value.returnToRoot?.();
      const id =
        row.id === null
          ? null
          : registration.value.revealTarget
            ? registration.value.revealTarget(row.id)
            : row.id;
      if (id) highlight(id);
    });
  });
  const searchFocused = signal(false);
  effect(() => {
    const node = field();
    if (
      !props.input.opened() ||
      !node ||
      composing() ||
      hasOpenModalSurface() ||
      page()?.recording?.()
    )
      return;
    cleanup(keymap.bind('mod+f', () => node.focus(), { when: 'always' }));
    if (!searchFocused()) return;
    const move = (delta: number) => {
      cursor.set(Math.max(0, Math.min(results().length - 1, cursor() + delta)));
      const row = activeResult();
      if (row) resultNodes.get(resultKey(row))?.reveal({ vertical: 'nearest' });
    };
    for (const [key, delta] of [
      ['up', -1],
      ['down', 1],
    ] as const)
      cleanup(keymap.bind(key, () => move(delta), { when: 'always', repeat: true }));
    cleanup(keymap.bind('escape', clearSearch, { when: 'always' }));
  });
  const railPadding = () => (terminal ? 8 : PANEL_INSET);
  const railWidth = () => {
    const raw = props.input.sidebarWidth?.();
    const requested = raw !== undefined && Number.isFinite(raw) ? raw : DEFAULT_SIDEBAR_WIDTH;
    if (terminal) return Math.min(BROWSER_MAX, Math.max(BROWSER_MIN, requested));
    const layout = insetLayout(usableWidth(), requested, 0, false);
    return Math.min(BROWSER_MAX, Math.max(BROWSER_MIN, layout.navigationWidth));
  };
  const theme = () => useResolvedTheme();
  const sidebarRowHover = (selected: boolean) => ({
    backgroundColor: selected
      ? terminal
        ? theme().colors.raised
        : modelSidebarUsesSheet()
          ? layeredColor(
              theme().surfaces.sheet.background,
              theme().surfaces.sheet.foregrounds.text,
              'hover',
              theme().dark,
              theme().highContrast,
            )
          : theme().surfaces.canvas.states.selected
      : theme().surfaces.canvas.states.quiet,
  });
  const sidebarRowActive = (selected: boolean) => ({
    backgroundColor:
      selected && modelSidebarUsesSheet()
        ? layeredColor(
            theme().surfaces.sheet.background,
            theme().surfaces.sheet.foregrounds.text,
            'press',
            theme().dark,
            theme().highContrast,
          )
        : theme().surfaces.canvas.states.press,
  });
  const sidebarSelectedFg = () =>
    modelSidebarUsesSheet()
      ? theme().surfaces.sheet.foregrounds.text
      : theme().surfaces.canvas.foregrounds.text;
  const searchBox = () => (
    <View style={{ paddingHorizontal: !rail() ? 8 : railPadding(), gap: 4 }}>
      <SettingsSearch
        sidebar={!terminal}
        label={tr('Search settings')}
        composing={composing.set}
        onFocus={() => searchFocused.set(true)}
        onBlur={() => searchFocused.set(false)}
        value={query()}
        ref={(node) => field.set(node)}
        change={(value) => {
          cursor.set(0);
          query.set(value);
        }}
        onSubmit={() => jump(activeResult())}
      />
      <If when={Boolean(query().trim())}>
        <Scroll
          style={{ maxHeight: 180, flexShrink: 1 }}
          contentStyle={{ gap: terminal ? 0 : 2, paddingTop: terminal ? 0 : 2 }}
        >
          <Each of={results()} key={resultKey}>
            {(row) => {
              const selected = () => activeResult() === row();
              return (
                <Button
                  emphasis="subtle"
                  surface="canvas"
                  fullWidth
                  ref={(node) => {
                    const key = resultKey(row());
                    resultNodes.set(key, node);
                    cleanup(() => resultNodes.delete(key));
                  }}
                  selected={selected()}
                  onPress={() => jump(row())}
                  style={{
                    minHeight: terminal ? 16 : sidebarRowHeight(),
                    flexDirection: 'column',
                    alignItems: 'stretch',
                    justifyContent: 'center',
                    paddingHorizontal: 8,
                    paddingVertical: terminal ? 0 : 4,
                    borderRadius: terminal ? 0 : lookRadius(theme().look, CONTROL_RADIUS),
                    ...(selected()
                      ? modelSidebarSelectedRowStyle()
                      : { backgroundColor: 'transparent' }),
                  }}
                  hoverStyle={sidebarRowHover(selected())}
                  activeStyle={sidebarRowActive(selected())}
                >
                  <Text
                    style={[
                      {
                        ...modelSidebarLabelStyle(),
                        color: selected()
                          ? sidebarSelectedFg()
                          : theme().surfaces.canvas.foregrounds.text,
                      },
                      { numberOfLines: 1, textOverflow: 'ellipsis' },
                    ]}
                  >
                    {[row().group, row().title].filter(Boolean).join(' › ')}
                  </Text>
                </Button>
              );
            }}
          </Each>
          <If when={!results().length}>
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                lineHeight: terminal ? 16 : 20,
                color: theme().surfaces.canvas.foregrounds.muted,
                paddingHorizontal: 8,
                paddingVertical: 6,
              }}
            >
              {tr('No matching settings')}
            </Text>
          </If>
        </Scroll>
      </If>
    </View>
  );
  let seenNavigation = props.input.navigation?.() ?? 0;
  effect(() => {
    const next = props.input.navigation?.() ?? 0;
    if (next === seenNavigation) return;
    seenNavigation = next;
    untracked(() => {
      const requestedPage = props.input.page;
      if (!requestedPage || !alive || busy()) return;
      const importTarget = parseImportSettingsPage(requestedPage);
      const [requestedBase, requestedFragment] = requestedPage.split('#');
      const targetRoute = {
        instance: props.context.instance,
        id: importTarget
          ? 'imports'
          : requestedBase === 'external-agents'
            ? 'connections'
            : requestedBase === 'tray-menu'
              ? 'general'
              : requestedBase!,
      };
      const target = resolveSettingsPage(pages(), targetRoute, (item) =>
        matches(item, targetRoute),
      );
      if (!target) return;
      const from = contributed()?.key ?? null;
      if (requestedPage === 'tray-menu' || importTarget || requestedFragment) {
        const targetRow: SearchDestination = {
          page: target.key,
          id: importTarget
            ? requestedPage
            : requestedPage === 'tray-menu'
              ? 'tray-menu'
              : requestedFragment!,
          title: '',
          group: '',
          keywords: [],
        };
        leave(() => {
          if (!alive || busy() || (contributed()?.key ?? null) !== from) return;
          if (!operations.pending().length) {
            operations.error.set('');
            operations.notice.set('');
          }
          anchor.set(null);
          props.route.set({ instance: target.instance.instance, id: target.id });
          pending.set(targetRow);
        });
        return;
      }
      choose({ from, to: target.key });
    });
  });
  const closeNow = () => {
    if (alive && !busy()) props.input.close();
  };
  const close = () => {
    if (alive && !busy()) leave(closeNow);
  };
  const backAction = (): BackAction => ({
    key: contributed()?.key ?? null,
    navigation: page()?.navigation() ?? null,
  });
  const back = (request: BackAction) => {
    if (
      !alive ||
      busy() ||
      request.key !== (contributed()?.key ?? null) ||
      request.navigation !== (page()?.navigation() ?? null)
    )
      return;
    if (page()?.back() ?? true) close();
  };
  const terminal = platform.idiom === 'terminal';
  // Overlays (Select, Popover, Menu) take Escape ahead of JS keymaps in NSH;
  // unbind while any main-window modal dialog is open so it owns Escape, and let
  // desktop inputs blur on first Escape before navigating back.
  effect(() => {
    if (!props.input.opened() || hasOpenModalSurface()) return;
    cleanup(
      keymap.bind('escape', () => back(backAction()), {
        when: terminal ? 'always' : 'notEditing',
      }),
    );
  });
  const input = (contribution: UiContributionRef): SettingsPageInput<JSX.Element> => ({
    settings: {
      openConnections(options?: OpenConnectionsOptions) {
        const target = pages().find((item) => item.id === 'connections');
        if (!target) return;
        connectionsIntent.set(
          options
            ? {
                ...options,
                returnToKey: contribution.key,
              }
            : null,
        );
        choose({ from: contribution.key, to: target.key });
      },
      connectionsIntent: () => connectionsIntent(),
      completeConnectionsIntent(connectionId?: string) {
        const intent = connectionsIntent();
        if (!intent) return;
        connectionsIntent.set(null);
        if (connectionId) intent.onConnectionSaved?.(connectionId);
        choose({ from: contribution.key, to: intent.returnToKey });
      },
      clearConnectionsIntent() {
        connectionsIntent.set(null);
      },
      attach(value) {
        const registration = { key: contribution.key, value };
        navigation.set(registration);
        return () => {
          if (navigation() === registration) navigation.set(null);
        };
      },
    },
  });
  const title = () =>
    page()?.title() ?? (contributed() ? contributionTitle(contributed()!) : tr('Settings'));
  const action = () => page()?.action?.() ?? null;
  const secondaryAction = () => page()?.secondaryAction?.() ?? null;
  const SETTINGS_NOTICE_TOAST_ID = 'settings.notice';
  let lastNotice = '';
  effect(() => {
    const message = operations.notice();
    if (!message) {
      if (lastNotice) {
        lastNotice = '';
        toast.dismiss(SETTINGS_NOTICE_TOAST_ID);
      }
      return;
    }
    if (message === lastNotice) return;
    lastNotice = message;
    toast.show({ id: SETTINGS_NOTICE_TOAST_ID, tone: 'info', message });
  });
  cleanup(() => {
    connectionsIntent.set(null);
    if (lastNotice) toast.dismiss(SETTINGS_NOTICE_TOAST_ID);
    if (!operations.pending().length) operations.notice.set('');
  });
  const iconButton = () =>
    ({
      ...modelControlStyle(),
      width: 32,
      ...(terminal ? { minHeight: 16, paddingVertical: 0, borderRadius: 0 } : {}),
      paddingHorizontal: 8,
      alignItems: 'center',
    }) as const;
  const backToApp = (fullWidth: boolean) => (
    <Button
      emphasis="subtle"
      surface="canvas"
      fullWidth={fullWidth}
      accessibilityLabel={tr('Back to app')}
      disabled={busy()}
      onPress={inputAction(close, null)}
      style={{
        ...modelControlStyle(),
        ...(terminal
          ? { minHeight: 16, paddingHorizontal: 8, paddingVertical: 0, borderRadius: 0 }
          : {
              minHeight: sidebarRowHeight(),
              height: sidebarRowHeight(),
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: lookRadius(theme().look, CONTROL_RADIUS),
            }),
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-start',
        gap: 8,
        ...(fullWidth ? { width: '100%' } : { flexShrink: 0 }),
      }}
      disabledStyle={modelDisabledStyle()}
    >
      <Icon
        name="back"
        size={sidebarIconSize()}
        color={theme().surfaces.canvas.foregrounds.secondary}
      />
      <Text
        style={[
          {
            ...modelSidebarLabelStyle(),
            color: theme().surfaces.canvas.foregrounds.secondary,
            ...(fullWidth ? { flex: 1, minWidth: 0 } : {}),
          },
          { numberOfLines: 1, textOverflow: 'ellipsis' },
        ]}
      >
        {tr('Back to app')}
      </Text>
    </Button>
  );
  const renderSectionButton = (item: () => UiContributionRef) => {
    const selected = () => contributed()?.key === item().key;
    return (
      <Button
        emphasis="subtle"
        surface="canvas"
        fullWidth={rail()}
        accessibilityLabel={tr('Settings section {section}', {
          section: contributionTitle(item()),
        })}
        disabled={busy()}
        selected={selected()}
        onPress={inputAction(choose, {
          from: contributed()?.key ?? null,
          to: item().key,
        })}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'flex-start',
          gap: 8,
          ...(terminal
            ? { minHeight: 16, paddingHorizontal: 8, paddingVertical: 0, borderRadius: 0 }
            : {
                minHeight: sidebarRowHeight(),
                height: sidebarRowHeight(),
                paddingHorizontal: rail() ? 8 : 12,
                paddingVertical: 0,
                borderRadius: lookRadius(theme().look, CONTROL_RADIUS),
              }),
          ...(selected() ? modelSidebarSelectedRowStyle() : { backgroundColor: 'transparent' }),
        }}
        hoverStyle={sidebarRowHover(selected())}
        activeStyle={sidebarRowActive(selected())}
        disabledStyle={modelDisabledStyle()}
      >
        <Icon
          name={Object.hasOwn(sectionIcons, item().id) ? sectionIcons[item().id]! : 'settings'}
          size={sidebarIconSize()}
          color={selected() ? sidebarSelectedFg() : theme().surfaces.canvas.foregrounds.secondary}
          filled={selected()}
        />
        <Text
          style={[
            {
              minWidth: 0,
              flexShrink: 1,
              ...modelSidebarLabelStyle(),
              fontWeight: selected() ? FONT_WEIGHTS.medium : undefined,
              color: selected()
                ? sidebarSelectedFg()
                : theme().surfaces.canvas.foregrounds.secondary,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {contributionTitle(item())}
        </Text>
      </Button>
    );
  };
  const sectionButtons = () => (
    <Each of={pages()} key={(item) => item.key}>
      {renderSectionButton}
    </Each>
  );
  const groupedSectionButtons = () => (
    <Each of={groupedPages()} key={(group) => group.id}>
      {(group, index) => (
        <View style={{ gap: terminal ? 0 : 2, paddingTop: terminal ? 0 : index() === 0 ? 2 : 10 }}>
          <If when={!terminal}>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                lineHeight: 20,
                fontWeight: FONT_WEIGHTS.medium,
                color: theme().surfaces.canvas.foregrounds.muted,
                paddingHorizontal: 8,
                paddingBottom: 2,
              }}
            >
              {sectionGroupLabel(group().id)}
            </Text>
          </If>
          <Each of={group().items} key={(item) => item.key}>
            {renderSectionButton}
          </Each>
        </View>
      )}
    </Each>
  );
  const hasOuterTopChrome = () => topChromeBar || Boolean(props.input.topChrome?.());
  const useInlineTitleBar = () => inlineTitleBar && !props.input.topChrome?.();
  const computerSwitcher = () => props.input.computerSwitcher?.() as JSX.Element;
  const narrowBackBar = () => {
    if (useInlineTitleBar()) {
      return (
        <TitleBar style={{ height: TITLE_BAR_HEIGHT }}>
          <View
            style={{
              flex: 1,
              flexDirection: 'row',
              alignItems: 'center',
              paddingHorizontal: 8,
            }}
          >
            {backToApp(false)}
            <View style={{ flex: 1 }} />
            {computerSwitcher()}
          </View>
        </TitleBar>
      );
    }
    if (terminal) return null;
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          paddingHorizontal: 8,
          paddingTop: hasOuterTopChrome() ? 4 : 8,
        }}
      >
        {backToApp(false)}
        <View style={{ flex: 1 }} />
        {computerSwitcher()}
      </View>
    );
  };
  const wide = signal(false);
  const columnMaxWidth = () => (wide() ? settingsWideColumnWidth : settingsColumnWidth);
  const headerGutter = () => (terminal ? 0 : windowSize().width < 640 ? 12 : settingsGutter);
  const insets = () => safeArea();
  const bottomInset = () => Math.max(insets().bottom, keyboardFrame().height);
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        flexDirection: rail() ? 'row' : 'column',
        backgroundColor: terminal ? theme().colors.background : theme().surfaces.canvas.background,
        paddingTop: insets().top,
        paddingLeft: insets().left,
        paddingRight: insets().right,
        paddingBottom: bottomInset(),
      }}
    >
      <If
        when={rail()}
        else={
          <View
            style={{
              flexShrink: 0,
              backgroundColor: terminal
                ? theme().colors.background
                : theme().surfaces.canvas.background,
              ...(terminal ? { borderBottomWidth: 1, borderBottomColor: theme().colors.line } : {}),
            }}
          >
            {narrowBackBar()}
            {!terminal ? searchBox() : null}
            <If
              when={terminal}
              else={
                <Scroll
                  horizontal
                  style={{ flexShrink: 0 }}
                  contentStyle={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    paddingHorizontal: 8,
                    paddingTop: useInlineTitleBar() ? 0 : 4,
                    paddingBottom: 8,
                    gap: 4,
                  }}
                >
                  {sectionButtons()}
                </Scroll>
              }
            >
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  paddingHorizontal: 8,
                  gap: 8,
                }}
              >
                {backToApp(false)}
                {computerSwitcher()}
                {sectionButtons()}
              </View>
            </If>
            {terminal ? searchBox() : null}
          </View>
        }
      >
        <View
          style={{
            width: railWidth(),
            flexShrink: 0,
            backgroundColor: terminal
              ? theme().colors.background
              : theme().surfaces.canvas.background,
            paddingTop: terminal
              ? 0
              : useInlineTitleBar() || topChromeBar
                ? 0
                : Boolean(props.input.topChrome?.())
                  ? PANEL_INSET
                  : panelTopInset(),
            gap: terminal ? 0 : 8,
            ...(terminal ? { borderRightWidth: 1, borderRightColor: theme().colors.line } : {}),
          }}
        >
          <If when={useInlineTitleBar()}>
            <TitleBar style={{ height: TITLE_BAR_HEIGHT }}>
              <View />
            </TitleBar>
          </If>
          <View
            style={{
              paddingHorizontal: railPadding(),
              gap: 8,
              ...(terminal ? { paddingBottom: 16 } : {}),
            }}
          >
            {backToApp(true)}
            {computerSwitcher()}
          </View>
          {searchBox()}
          <Scroll
            style={{ flex: 1, minHeight: 0 }}
            contentStyle={{
              paddingHorizontal: railPadding(),
              paddingBottom: terminal ? 16 : PANEL_INSET,
              gap: terminal ? 0 : 2,
            }}
          >
            {groupedSectionButtons()}
          </Scroll>
        </View>
      </If>
      <View
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 0,
          margin: terminal ? 0 : PANEL_INSET,
          marginStart: terminal || rail() ? 0 : PANEL_INSET,
          marginTop:
            terminal || !rail()
              ? 0
              : topChromeBar
                ? 0
                : Boolean(props.input.topChrome?.())
                  ? PANEL_INSET
                  : panelTopInset(),
          ...(terminal && rail() ? { paddingLeft: 16 } : {}),
          ...(terminal
            ? {}
            : {
                backgroundColor: theme().surfaces.panel.background,
                borderRadius: lookRadius(theme().look, PAGE_RADIUS),
                borderWidth: 1,
                boxShadow: theme().dark
                  ? 'inset 0 1px 0 #ffffff0d, 0 2px 8px #00000038'
                  : '0 1px 2px #0c121c0e',
                borderColor: theme().colors.lineSoft,
              }),
          overflow: 'hidden',
        }}
      >
        <View desktop={rail() && useInlineTitleBar() ? windowDrag : undefined}>
          <View
            style={{
              width: '100%',
              ...(terminal ? {} : { maxWidth: columnMaxWidth(), alignSelf: 'center' as const }),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              minHeight: terminal ? 16 : rail() ? 48 : 44,
              paddingTop: terminal ? 0 : 18,
              paddingBottom: terminal ? 0 : 8,
              paddingStart: headerGutter() + settingsHeaderInset,
              paddingEnd: headerGutter(),
            }}
          >
            <If when={page()?.nested() ?? false}>
              <Button
                emphasis="quiet"
                surface="panel"
                disabled={busy()}
                accessibilityLabel={page()?.backLabel?.() ?? tr('Back')}
                tooltip={<Tooltip content={tr('Back')} />}
                onPress={inputAction(back, backAction())}
                style={{
                  ...iconButton(),
                  marginStart: terminal ? 0 : -8,
                }}
              >
                <Icon name="back" color={theme().surfaces.panel.foregrounds.secondary} />
              </Button>
            </If>
            {page()?.titleIcon?.()}
            <Text
              role="header"
              style={[
                {
                  flex: 1,
                  minWidth: 0,
                  color: theme().surfaces.panel.foregrounds.text,
                  fontSize: theme().typography.fontSizes.heading,
                  lineHeight: terminal ? 16 : 28,
                  ...(terminal ? {} : { letterSpacing: -0.35 }),
                  fontWeight: FONT_WEIGHTS.semibold,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {title()}
            </Text>
            <If when={secondaryAction()}>
              <SettingsButton
                label={secondaryAction()!.label}
                tone="quiet"
                disabled={operations.busy() || busy() || secondaryAction()!.disabled}
                onPress={() => secondaryAction()?.run()}
              />
            </If>
            <If when={action()}>
              <SettingsButton
                label={action()!.label}
                disabled={operations.busy() || busy() || action()!.disabled}
                onPress={() => action()?.run()}
              />
            </If>
          </View>
        </View>
        <If
          when={
            (!page()?.ownsError?.() && Boolean(operations.error())) ||
            operations.pending().length > 0
          }
        >
          <View
            style={{
              ...settingsColumnStyle(wide()),
              paddingBottom: terminal ? 0 : 8,
            }}
          >
            <InlineCallout
              tone={!page()?.ownsError?.() && operations.error() ? 'danger' : 'info'}
              message={
                (!page()?.ownsError?.() && operations.error()) ||
                tr('Checking whether settings changes were applied…')
              }
            />
          </View>
        </If>
        <SettingsPageTransition
          routeKey={() =>
            page()?.nested()
              ? `${contributed()?.key ?? ''}:${page()?.navigation() ?? ''}`
              : (contributed()?.key ?? '')
          }
          nested={() => Boolean(page()?.nested())}
        >
          <Each of={contributed() ? [contributed()!] : []} key={(item) => item.key}>
            {(item) => {
              // Coming back from a page opened here finds this one where it was left. A page
              // opened from it, and a section chosen from the rail, start at their top.
              const place = {};
              return (
                <SettingsWideProvider value={wide.set}>
                  <SettingsAnchorProvider value={() => anchor()}>
                    <SettingsAnchorHighlightProvider value={setAnchorHighlight}>
                      <SettingsReadingPlaceProvider
                        value={() => (page()?.nested() ? null : readingPlace(place, 'page'))}
                      >
                        <SettingsDraftFocusProvider value={{}}>
                          {(() => {
                            const current = item();
                            return untracked(() =>
                              runtime.render(current, { sessionId: null, input: input(current) }),
                            );
                          })()}
                        </SettingsDraftFocusProvider>
                      </SettingsReadingPlaceProvider>
                    </SettingsAnchorHighlightProvider>
                  </SettingsAnchorProvider>
                </SettingsWideProvider>
              );
            }}
          </Each>
        </SettingsPageTransition>
      </View>
    </View>
  );
}
