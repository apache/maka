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

import { host } from 'maka/host';
import {
  batch,
  cleanup,
  computed,
  createAnimatedValue,
  Easing,
  effect,
  Image,
  keymap,
  LayoutAnimation,
  lifecycle,
  host as shell,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Storage,
  Text,
  untracked,
  View,
  type InputRef,
  type JSX,
  type ScrollRef,
  type Signal,
} from 'nsh';
import { Menu, MenuItem, MenuSeparator } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import { supportsLauncherCommand, watchLauncherCommand } from './launcherCommand';
import { registerQuickToolsShortcutReconciler } from './quickToolsSettingsBus';
import { createShortcutCoordinator, type ShortcutBindingTarget } from './quickToolsSettingsCore';
import { inputEditor } from './ComposerEditor';
import { attachDictation, DictationLivePreview } from './InlineDictation';
import { realtime } from './bakaRealtime';
import { holdDictation, holdDictationWindowContext } from './holdDictation';
import { dictationPreferences, supportsDictation } from './dictationPreferences';
import { InlineCallout, Toaster } from './Feedback';
import { useLocalDayClock } from './localDayClock';
import { rememberInput, historyAtSelection, shouldRememberQuery } from './quick-input-history';
import {
  clearUnavailableQuickToolSurfaces,
  hasQuickPanelContribution,
  openQuickToolPanel,
  openQuickToolSettings,
  openQuickToolSurface,
  quickPanelTarget,
} from './quick-tool-host';
import {
  GlobalShortcut,
  Window,
  currentWindow,
  isAvailable as desktopAvailable,
} from 'nsh/desktop';
import type { UiContributionRef } from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  quickPanelView,
  quickToolView,
  type QuickBakaDraftInput,
  type QuickFallback,
  type QuickIcon,
  type QuickInlineScope,
  type QuickAction,
  type QuickOpenSessionOptions,
  type QuickPanelOptions,
  type QuickPreview,
  type QuickToolHandle,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { matchOf } from '../../../../plugins/shared/quick-search';
import { Icon } from './Icon';
import { loadDraft, saveDraft, type Output } from './host';
import { createNavigationGuard, stageBakaDraft } from './quick-baka-draft';
import { roomResult } from './roomMessage';
import { getToastStore } from './toastStore';
import { hasComposerContent } from '../../../../packages/plugin-sdk/src/composer-view.js';
import {
  MakaMark,
  QUICK_BAR_SLOT,
  QUICK_ROW_HEIGHT,
  QUICK_SECTION_HEIGHT,
  QuickFooter,
  QuickKeycap,
  QuickRow,
  QuickSectionTitle,
  quickBarStyle,
  quickInputStyle,
} from './QuickBar';
import { tr } from './locale';
import { SettingsButton } from './SettingsPage';
import { realtimeConflict, toolStoragePath, type ToolEntry } from './QuickCommands';
import { entryMatch, sameShortcut } from './quick-commands';
import { inlineScopeKeywords, isEntryScopeable, matchScopePrefix } from './quick-scope';
import {
  applyFallbackPrefs,
  buildSearchSections,
  collectFallbacks,
  EMPTY_FALLBACKS,
  formatFallbackQuery,
  normalizeFallbackDetail,
  packLauncherSections,
  type CollectedFallbacks,
  type FallbackSource,
  type LauncherSection,
} from './quick-fallbacks';
import {
  quickPluginName,
  QuickToolSettings,
  createToolNavigation,
  type QuickTools,
} from './QuickTools';
import {
  createFrontmostTracker,
  createUsagePersistence,
  deduplicateHomeTools,
  entryRecommendedAt,
  entryTrailing,
  homeRecommendations,
  resolveEntryAliasTag,
  resolveRowPluginName,
  selectedRowIndex,
  selectionAfterAction,
  type RowSelection,
  isFrequent,
  ranked,
  recommended,
  type Usage,
  type UsageContext,
} from './quick-results';
import { errorText, renderText } from './text';
import { inputSourcePreferences } from './inputSourcePreferences';
import { shouldSuppressTrayLauncherReopen } from './trayMenuCore';
import type { TrayLauncherToggleOptions } from './trayMenuPreferences';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  MOTION_TOKENS,
  PILL,
  darkBackground,
  dropdownMotionConfig,
  resolveFloatingSurfaceStyle,
  resolveInputBorderRadius,
  resolveInteractiveSurfaceTextColors,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  resolveTitleTextStyle,
  resolveTopHighlightStyle,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';

function resolveInputTextStyle(theme: ResolvedTheme) {
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  return {
    fontSize: touch ? 16 : FONT_SIZES.body,
    lineHeight: theme.terminal ? 16 : touch ? 22 : 20,
  };
}

const MAX_HEIGHT = 560;
const MAX_LIST_HEIGHT = 360;
const LIST_PADDING_Y = 4;
/** Settings pages scroll inside a fixed height, so the popup does not jump with their content. */
const SETTINGS_HEIGHT = 440;
const USAGE_KEY = 'maka.quick-launcher.usage';

type ToolScope = {
  entry: ToolEntry;
  previous: { query: string; selection: RowSelection };
};

type Navigation = {
  /** Takes the conversation out of the panes showing it, which saves their draft. */
  vacate(sessionId: string): Promise<boolean>;
  /** `message` goes out once the conversation can send; it must have no draft. */
  open(sessionId: string, message?: string): boolean;
};

const frameStyle = (theme: ResolvedTheme) =>
  ({
    backgroundColor: theme.surfaces.floating.background,
    borderRadius: resolveThemeNominalRadius(theme, 16),
    borderWidth: theme.geometry.lineWidth,
    borderColor: theme.colors.lineSoft,
    ...resolveTopHighlightStyle(theme),
    overflow: 'hidden',
  }) as const;

type UsageStore = {
  current(): Usage;
  loaded(): boolean;
  record(key: string, context?: UsageContext): void;
  failure(): ReturnType<typeof errorText> | null;
};

function createUsageStore(prepare?: () => Promise<void>): UsageStore {
  const usage = signal<Usage>({});
  const loaded = signal(false);
  const failure = signal<ReturnType<typeof errorText> | null>(null);
  const report = (reason: unknown) =>
    failure.set(errorText(reason, 'Could not load or save launcher history.'));
  const persistence = createUsagePersistence({
    storage: Storage,
    usageKey: USAGE_KEY,
    prepare,
    onChange(next) {
      usage.set(next);
    },
    onLoaded() {
      loaded.set(true);
    },
    onSaved() {
      failure.set(null);
    },
    onError: report,
  });
  return {
    current: usage,
    loaded,
    failure,
    record(key, context) {
      persistence.record(key, context);
    },
  };
}

type Row = {
  actions?: readonly QuickAction[] | (() => Promise<readonly QuickAction[]>) | undefined;
  itemId?: string;
  privateQuery?: boolean | undefined;
  key: string;
  icon: QuickIcon | 'maka';
  image?: (() => string | undefined) | undefined;
  title: string;
  pluginName?: string | undefined;
  detail?: string | undefined;
  trailing?: string | undefined;
  shortcutLabel?: string | undefined;
  alias?: string | undefined;
  badge?: string | undefined;
  section?: string | undefined;
  pinned?: boolean | undefined;
  unread?: boolean;
  action?: string | undefined;
  /** The tool behind the row, whose settings the row opens. */
  tool?: UiContributionRef | undefined;
  run?: (() => void) | undefined;
};

type Section = LauncherSection<Row>;

function LauncherRow(props: {
  row: Row;
  shortcut?: string | undefined;
  selected: boolean;
  select?: (() => void) | undefined;
  pressed(): void;
  activate(row: Row): void;
}) {
  const theme = () => useResolvedTheme();
  return (
    <QuickRow
      label={[
        props.row.action === props.row.title ? undefined : props.row.action,
        props.row.title,
        props.row.pluginName,
        props.row.unread ? props.row.detail : undefined,
      ]
        .filter(Boolean)
        .join(' ')}
      title={props.row.title}
      pluginName={props.row.pluginName}
      detail={props.select ? undefined : props.row.detail}
      tag={props.select || props.shortcut ? undefined : (props.row.alias ?? props.row.badge)}
      keycap={props.shortcut ?? (props.select ? undefined : props.row.shortcutLabel)}
      trailing={props.select || props.shortcut ? undefined : props.row.trailing}
      icon={props.row.icon}
      image={props.row.image?.()}
      pinned={props.row.pinned === true}
      unread={props.row.unread === true}
      selected={props.selected}
      previewRow={props.select !== undefined}
      onPress={() => {
        if (props.select) props.select();
        else props.activate(props.row);
        // A press takes the keyboard to the row; typing goes on in the query.
        props.pressed();
      }}
    />
  );
}

function ResultPreview(props: { value: QuickPreview | undefined }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        flex: 1,
        minWidth: 0,
        height: '100%',
        minHeight: 0,
        overflow: 'hidden',
        padding: 16,
        gap: 12,
        backgroundColor:
          darkBackground(theme().surfaces.canvas.background) !== theme().dark
            ? theme().surfaces.group.background
            : theme().surfaces.canvas.background,
        borderLeftWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
      }}
    >
      <If when={props.value !== undefined}>
        <View style={{ flex: 1, minHeight: 0, gap: 8 }}>
          <If when={props.value?.image}>
            <View
              style={{
                flex: 1,
                minHeight: 0,
                width: '100%',
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
                backgroundColor: theme().surfaces.sheet.background,
                overflow: 'hidden',
              }}
            >
              <Image
                src={props.value!.image!}
                style={[{ flex: 1, minHeight: 0, width: '100%' }, { objectFit: 'contain' }]}
              />
            </View>
          </If>
          <If when={props.value?.text}>
            <Scroll
              testID="quick-preview-scroll"
              style={
                props.value?.image ? { maxHeight: 48, flexShrink: 0 } : { flex: 1, minHeight: 0 }
              }
            >
              <Text
                testID="quick-preview-text"
                style={{
                  ...resolveReadingTextStyle(theme()),
                  color: theme().colors.text,
                  userSelect: 'text',
                }}
              >
                {props.value?.text}
              </Text>
            </Scroll>
          </If>
        </View>
        <If when={(props.value?.fields?.length ?? 0) > 0}>
          <View
            testID="quick-preview-fields"
            style={{
              flexShrink: 0,
              gap: 4,
              paddingTop: 12,
              borderTopWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.lineSoft,
            }}
          >
            <Each
              of={props.value?.fields ?? []}
              key={(f: QuickPreview['fields'][number]) => f.label}
            >
              {(field) => (
                <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 12 }}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      color: theme().colors.muted,
                      flexShrink: 0,
                    }}
                  >
                    {field().label}
                  </Text>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.secondary,
                      flexShrink: 1,
                      minWidth: 0,
                      textAlign: 'right',
                      numberOfLines: 1,
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {field().value}
                  </Text>
                </View>
              )}
            </Each>
          </View>
        </If>
      </If>
    </View>
  );
}

/** A tool's settings in place of the results; Escape or the back button returns to them. */
function QuickSettings(props: { quick: QuickTools; tool: UiContributionRef; back(): void }) {
  const theme = () => useResolvedTheme();
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const navigation = createToolNavigation();
  const busy = () => navigation.inner()?.busy?.() ?? false;
  const back = () => {
    if (busy() || !navigation.back()) return;
    navigation.leave(props.back);
  };
  cleanup(keymap.bind('escape', back, { when: 'always' }));
  const action = () => navigation.inner()?.action?.() ?? null;
  return (
    <View>
      <View
        desktop={{ windowDrag: true }}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          height: 52,
          paddingLeft: 12,
          paddingRight: 16,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
        }}
      >
        <Button
          emphasis="quiet"
          surface="floating"
          pressScale="icon"
          accessibilityLabel={navigation.inner()?.backLabel?.() ?? tr('Back')}
          tooltip={tr('Back')}
          disabled={busy()}
          onPress={back}
          style={{
            width: 28,
            minHeight: 28,
            height: 28,
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="back" color={floatingText().muted} size={16} />
        </Button>
        <Text
          style={[
            {
              ...resolveTitleTextStyle(theme()),
              flex: 1,
              minWidth: 0,
              color: theme().colors.text,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {navigation.inner()?.title() ?? props.quick.title(props.tool)}
        </Text>
        <If when={action() !== null}>
          <Button
            emphasis="quiet"
            surface="floating"
            accessibilityLabel={action()!.label}
            disabled={busy() || action()!.disabled === true}
            onPress={() => action()!.run()}
            style={{
              minHeight: 28,
              height: 28,
              paddingHorizontal: 12,
              paddingVertical: 0,
              borderRadius: resolveThemeNominalRadius(theme(), PILL),
              justifyContent: 'center',
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.secondary,
                lineHeight: 18,
                fontWeight: FONT_WEIGHTS.medium,
                color: floatingText().accent,
              }}
            >
              {action()!.label}
            </Text>
          </Button>
        </If>
      </View>
      <View style={{ height: SETTINGS_HEIGHT, paddingTop: 12 }}>
        <QuickToolSettings
          quick={props.quick}
          tool={props.tool}
          recording={navigation.recording}
          attach={navigation.attach}
        />
      </View>
    </View>
  );
}

type VoiceRequest = 'automatic' | 'manual' | null;

type InlineToolScope = {
  readonly key: string;
  readonly alias?: string | undefined;
  readonly triggers?: readonly string[] | undefined;
  readonly item: ToolEntry;
};

function toInlineToolScope(tool: UiContributionRef, scope: QuickInlineScope): InlineToolScope {
  const key = `${toolStoragePath(tool)}/${scope.id}`;
  const keywords = inlineScopeKeywords(scope);
  return {
    key,
    alias: scope.alias,
    triggers: scope.triggers,
    item: {
      key,
      tool,
      entry: {
        id: scope.id,
        title: scope.title,
        icon: scope.icon,
        keywords,
      },
    },
  };
}

function collectInlineScopes(quick: QuickTools): InlineToolScope[] {
  return quick
    .attached()
    .flatMap(({ tool, handle }) =>
      (handle.scopes?.() ?? []).map((scope) => toInlineToolScope(tool, scope)),
    );
}

function scopeLimit(entry: ToolEntry | null, total: number): number | undefined {
  const maxItems = entry?.entry.maxItems;
  if (maxItems === 'unlimited') return total;
  if (typeof maxItems === 'number' && Number.isFinite(maxItems) && maxItems >= 0) {
    return Math.floor(maxItems);
  }
  return undefined;
}

export function Launcher(props: {
  quick: QuickTools;
  usage: UsageStore;
  focused(): boolean;
  commandHeld(): boolean;
  overlay: Signal<boolean>;
  listenOnOpen: Signal<VoiceRequest>;
  history(): string[];
  remember(text: string): void;
  query: Signal<string>;
  failure: Signal<ReturnType<typeof errorText> | null>;
  /** The tool whose settings show in place of the results. */
  page: Signal<UiContributionRef | null>;
  /** The tool entered by choosing its entry, searched with what is typed. */
  scope(): ToolEntry | null;
  inlineScopes?: (() => readonly InlineToolScope[]) | undefined;
  selection: Signal<RowSelection>;
  enter(item: ToolEntry, text: string): void;
  leave(): void;
  context?: (() => UsageContext) | undefined;
}) {
  const theme = () => useResolvedTheme();
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const scopePillText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', {
      backdrop: theme().colors.pressed,
    });
  const popup = desktopAvailable ? currentWindow() : null;
  const shortcut = (index: number) =>
    props.commandHeld() && index < 9 ? keymap.label(`mod+${index + 1}`) : undefined;
  const { query, failure, selection } = props;
  const problem = () => failure() ?? props.usage.failure();

  const { quick } = props;
  const candidates = computed(() =>
    quick
      .attached()
      .filter(({ tool }) => !props.scope() || props.scope()!.tool.key === tool.key)
      .flatMap(({ tool, handle }) => {
        const pluginName = quickPluginName(tool);
        return handle.items().map((item) => {
          const key = `${toolStoragePath(tool)}/${item.id}`;
          return {
            key,
            itemId: item.id,
            privateQuery: item.privateQuery,
            actions: item.actions,
            icon: item.icon,
            image: item.image,
            title: item.title,
            pluginName: resolveRowPluginName(item.title, pluginName),
            detail: item.detail,
            badge: item.badge,
            section: item.section,
            pinned: item.pinned === true,
            trailing: !item.source || item.source === pluginName ? undefined : item.source,
            action: item.action,
            tool: quick.configurable(tool) ? tool : undefined,
            match: item.match,
            recommendedAt: item.recommendedAt,
            unread: item.recommendedAt !== undefined,
            remembered: item.remembered === true,
            run: item.run
              ? () => {
                  if (item.remembered) props.usage.record(key, props.context?.());
                  item.run?.();
                }
              : undefined,
          };
        });
      }),
  );
  const input = signal<InputRef | undefined>(undefined);
  const inputFocused = signal(false);
  const syncedValue = signal<string | null>(null);
  const refocus = () => input()?.focus();
  // A tool can be entered from a result row while the query does not have focus.
  effect(() => {
    props.scope();
    untracked(refocus);
  });
  const entries = computed(() =>
    quick.entries().map((item) => {
      const { key, tool, entry } = item;
      const choice = quick.commands.choice(key);
      const alias = resolveEntryAliasTag(choice?.alias);
      const trailing = entryTrailing({
        unread: entry.unread,
        trailing: entry.trailing,
        shortcutLabel: choice?.shortcut ? keymap.label(choice.shortcut) : undefined,
        commandLabel: tr('Command'),
      });
      return {
        key,
        item,
        entry,
        alias,
        icon: entry.icon,
        title: entry.title,
        pluginName: resolveRowPluginName(entry.title, quickPluginName(tool)),
        detail: entry.detail,
        image: entry.image,
        unread: entry.unread,
        recommendedAt: entryRecommendedAt(entry),
        shortcutLabel: trailing.shortcut,
        // As Raycast does: the kind of row, after its shortcut, without hiding an unread timestamp.
        trailing: trailing.label,
        action: tr('Open'),
        tool,
        run() {
          props.usage.record(key, props.context?.());
          if (entry.run) entry.run();
          else props.enter(item, '');
        },
      };
    }),
  );
  const fallbackInlineScopes = props.inlineScopes
    ? null
    : computed(() => collectInlineScopes(quick));
  const inlineScopes = () => (props.inlineScopes ? props.inlineScopes() : fallbackInlineScopes!());
  const home = computed(() => query().trim() === '' && props.scope() === null);
  const collectedFallbacks = computed(
    (): CollectedFallbacks<{ tool: UiContributionRef; handle: QuickToolHandle }> => {
      const text = query().trim();
      if (props.scope() !== null || !text) return EMPTY_FALLBACKS;
      const sources: FallbackSource<{ tool: UiContributionRef; handle: QuickToolHandle }>[] = [];
      for (const attached of quick.attached()) {
        const getFallbacks = attached.handle.fallbacks;
        if (!getFallbacks) continue;
        sources.push({
          toolPath: toolStoragePath(attached.tool),
          packageId: attached.tool.instance.package.id,
          toolId: attached.tool.id,
          tool: attached,
          fallbacks: (value) => getFallbacks.call(attached.handle, value),
        });
      }
      return applyFallbackPrefs(collectFallbacks(sources, text), quick.fallbacks.current());
    },
  );
  const barFallbacks = computed(() => collectedFallbacks().bar);
  const modEnterFallback = computed(() => collectedFallbacks().modEnter);
  const rowFallbacks = computed((): Row[] =>
    collectedFallbacks().row.map((entry) => ({
      key: entry.key,
      icon: entry.fallback.icon ?? entry.tool.handle.entries()[0]?.icon ?? 'app',
      title: entry.fallback.title,
      pluginName: resolveRowPluginName(entry.fallback.title, quickPluginName(entry.tool.tool)),
      detail: normalizeFallbackDetail(entry.fallback.detail),
      action: entry.fallback.title,
      tool: quick.configurable(entry.tool.tool) ? entry.tool.tool : undefined,
      run: () => {
        const text = query().trim();
        if (text) entry.fallback.run(text);
      },
    })),
  );
  const results = (): Row[] => {
    const text = query();
    // Inside an entered tool only its results are offered.
    const found = (props.scope() === null ? entries() : []).flatMap((row) => {
      const match =
        entryMatch(text, row.alias, row.entry.keywords) ??
        matchOf([row.entry.title, ...row.entry.keywords], text);
      return match === null ? [] : [{ ...row, match }];
    });
    const matches = [...candidates(), ...found];
    return ranked(
      matches,
      props.usage.current(),
      scopeLimit(props.scope(), matches.length),
      props.context?.(),
    );
  };
  const recommendations = (): Row[] => {
    const usage = props.usage.current();
    const pool = [
      ...candidates(),
      ...entries().map((row) => ({
        ...row,
        remembered: true,
      })),
    ];
    return recommended(pool, usage, props.context?.()).map((row) => {
      const used = Object.hasOwn(usage, row.key) ? usage[row.key] : undefined;
      return {
        ...row,
        detail:
          row.recommendedAt !== undefined || row.unread
            ? row.detail
            : used !== undefined && isFrequent(used)
              ? tr('Frequently used')
              : undefined,
      };
    });
  };
  const sections = computed((): Section[] => {
    if (home()) {
      const homeRecommended = homeRecommendations(
        recommendations(),
        entries(),
        (row) => `${row.tool.instance.package.id}/${row.entry.id}`,
        props.usage.loaded(),
      );
      const homeTools = deduplicateHomeTools(homeRecommended, entries());
      return packLauncherSections([
        {
          key: 'recommended',
          title: tr('Recommended'),
          rows: homeRecommended,
        },
        { key: 'tools', title: tr('Tools'), rows: homeTools },
      ]);
    }
    return buildSearchSections({
      results: results(),
      fallbacks: rowFallbacks(),
      fallbackTitle: tr('Use "{query}" with…', { query: formatFallbackQuery(query()) }),
      grouped: props.scope() !== null,
    });
  });
  const rows = computed(() => sections().flatMap((section) => section.rows));
  const selected = computed(() => selectedRowIndex(rows(), selection()));
  const select = (index: number) => {
    const row = rows()[index];
    selection.set(row ? { key: row.key, index } : null);
  };
  const previewer = computed(() => {
    const scope = props.scope();
    return scope && rows().length ? quick.handles().get(scope.tool.key)?.preview : undefined;
  });
  const preview = computed(() => {
    const id = rows()[selected()]?.itemId;
    return id === undefined ? undefined : previewer()?.(id);
  });
  // Where each listed row sits; a section's first row reveals its title with it.
  const placement = computed(() => {
    const spans: { top: number; bottom: number }[] = [];
    const current = sections();
    if (!current.length) return { spans, height: 0 };
    let y = LIST_PADDING_Y;
    for (const section of current) {
      const top = y;
      if (section.title !== null) y += QUICK_SECTION_HEIGHT;
      section.rows.forEach((_, index) => {
        y += QUICK_ROW_HEIGHT;
        spans.push({
          top: index === 0 ? (top === LIST_PADDING_Y ? 0 : top) : y - QUICK_ROW_HEIGHT,
          bottom: y,
        });
      });
    }
    const height = y + LIST_PADDING_Y;
    if (spans.length) spans[spans.length - 1]!.bottom = height;
    return { spans, height };
  });
  const listHeight = computed(() => Math.min(placement().height, MAX_LIST_HEIGHT));
  let list: ScrollRef | undefined;
  let scrolled = 0;
  const reveal = (y: number) => {
    scrolled = y;
    list?.scrollTo({ y, animated: false });
  };
  effect(() => {
    const span = placement().spans[selected()];
    if (span === undefined) return;
    const viewport = previewer() ? MAX_LIST_HEIGHT : listHeight();
    if (span.top < scrolled) reveal(span.top);
    else if (span.bottom > scrolled + viewport) reveal(span.bottom - viewport);
  });
  const confirm = signal<QuickAction | null>(null);
  const menuOpen = signal(false);
  // The settings page and native popup handle Escape on their own.
  effect(() => {
    if (props.scope() === null || props.page() !== null || menuOpen() || confirm()) return;
    cleanup(keymap.bind('escape', props.leave, { when: 'always' }));
  });
  effect(() => {
    if (
      !inputFocused() ||
      props.scope() === null ||
      props.page() !== null ||
      menuOpen() ||
      confirm()
    )
      return;
    cleanup(
      keymap.bind(
        'backspace',
        () => {
          if (query() === '') props.leave();
        },
        { when: 'always', passThrough: true },
      ),
    );
  });
  let cursor = { index: -1, draft: '', text: '' };
  const navigate = (direction: -1 | 1) => {
    cancelVoice();
    const index = selected();
    const next = props.scope()
      ? null
      : historyAtSelection(props.history(), index, cursor, query(), direction);
    if (next) {
      cursor = next;
      selection.set(null);
      query.set(next.text);
    } else {
      cursor = { index: -1, draft: '', text: '' };
      select(Math.max(0, Math.min(rows().length - 1, index + direction)));
    }
  };
  const executeRow = (row: Row) => {
    if (!row.run || menuOpen() || confirm()) return;
    cancelVoice();
    if (shouldRememberQuery(props.scope() !== null, row.privateQuery)) props.remember(query());
    row.run();
  };
  const runFallback = (entry: { fallback: QuickFallback }) => {
    const text = query().trim();
    if (!text || menuOpen() || confirm()) return;
    cancelVoice();
    props.remember(text);
    entry.fallback.run(text);
  };
  const activate = () => {
    if (menuOpen() || confirm() || composing()) return;
    const row = rows()[selected()];
    if (row) executeRow(row);
    refocus();
  };
  /** Mod+1 to Mod+9 run the row with that number, counting from the top. */
  const runNumbered = (index: number) => {
    const row = rows()[index];
    if (!row) return;
    select(index);
    executeRow(row);
    refocus();
  };
  const voiceRange = signal({ start: 0, end: 0 });
  const composing = signal(false);
  const preferencesReady = signal(false);
  const voiceAvailable = () =>
    supportsDictation() &&
    quick.attached().some(({ handle }) => handle.dictation === true) &&
    dictationPreferences.enabled() &&
    props.page() === null &&
    !props.scope();
  const voiceActive = () => voiceAvailable() && props.focused() && !menuOpen();
  const voiceEditor = computed(() => {
    const node = input();
    return node
      ? inputEditor(node, {
          value: query,
          setValue(value) {
            selection.set(null);
            query.set(value);
          },
          selection: voiceRange,
          setSelection: voiceRange.set,
          composing,
          focused: inputFocused,
        })
      : null;
  });
  const voice = attachDictation('quick-launcher', {
    quickLauncher: true,
    editor: voiceEditor,
    draft: query,
    selection: voiceRange,
    active: voiceActive,
    send() {},
    error: (reason) => failure.set(errorText(reason, 'Dictation')),
  });
  const cancelVoice = () => {
    props.listenOnOpen.set(null);
    if (voice.phase() !== 'idle') voice.cancel();
  };
  const useVoice = () => {
    if (!voiceActive()) return;
    failure.set(null);
    switch (voice.phase()) {
      case 'idle':
        void voice.start();
        break;
      case 'recording':
      case 'paused':
      case 'retry':
        void voice.finish(false);
        break;
      case 'insert':
        void voice.insert();
        break;
    }
  };
  const voiceLabel = () => {
    switch (voice.phase()) {
      case 'starting':
        return tr('Preparing microphone…');
      case 'recording':
        return tr('Recording');
      case 'paused':
        return tr('Finish and transcribe');
      case 'upload':
        return tr('Transcribing…');
      case 'retry':
        return tr('Retry transcription');
      case 'insert':
        return tr('Insert transcript');
      default:
        return tr('Dictation');
    }
  };
  if (supportsDictation())
    void dictationPreferences.initialize().then(() => preferencesReady.set(true));
  effect(() => {
    if (!voiceActive()) {
      untracked(() => {
        if (voice.phase() !== 'idle') voice.cancel();
      });
      return;
    }
    if (!preferencesReady() || !voiceEditor() || !props.listenOnOpen()) return;
    const manual = props.listenOnOpen() === 'manual';
    const automatic = dictationPreferences.listenOnOpen();
    untracked(() => {
      props.listenOnOpen.set(null);
      if ((manual || automatic) && !query() && !composing()) useVoice();
    });
  });
  cleanup(() => voice.cancel());
  const actionQuery = signal('');
  const actionInput = signal<InputRef | null>(null);
  const actionFocused = signal(false);
  const actionComposing = signal(false);
  const activeAction = signal(0);
  const choices = signal<readonly QuickAction[]>([]);
  const visibleActions = computed(() => {
    const needle = actionQuery().trim().toLocaleLowerCase();
    return choices()
      .map((action, slot) => ({ action, slot }))
      .filter(({ action }) => action.title.toLocaleLowerCase().includes(needle));
  });
  let menuRequest = 0;
  const setMenu = (open: boolean) => {
    if (open && !rows().length) return;
    if (open) cancelVoice();
    actionQuery.set('');
    activeAction.set(0);
    actionComposing.set(false);
    const ticket = ++menuRequest;
    menuOpen.set(open);
    if (!open) {
      if (props.page() === null) refocus();
      return;
    }
    const row = rows()[selected()];
    if (!row) return;
    const primary: QuickAction[] =
      row.run && row.action
        ? [
            {
              icon: row.icon === 'maka' ? 'command' : row.icon,
              title: row.action,
              run: () => executeRow(row),
            },
          ]
        : [];
    const settings: QuickAction[] = row.tool
      ? [
          {
            title: tr('{tool} settings', { tool: quick.title(row.tool) }),
            icon: 'settings',
            startsGroup: true,
            run: () => openSettings(row.tool!),
          },
        ]
      : [];
    if (Array.isArray(row.actions)) {
      choices.set([...primary, ...row.actions, ...settings]);
      return;
    }
    choices.set([...primary, ...settings]);
    if (typeof row.actions === 'function')
      void row.actions().then(
        (extra) => {
          if (ticket === menuRequest) choices.set([...primary, ...extra, ...settings]);
        },
        (reason) => failure.set(errorText(reason, 'Could not run {tool}.', { tool: row.title })),
      );
  };
  const runAction = (action: QuickAction) => {
    const previousIndex = selected();
    const previousKey = rows()[previousIndex]?.key;
    action.run();
    const next = selectionAfterAction(rows(), previousKey, previousIndex);
    if (next !== undefined) selection.set(next);
  };
  const selectAction = (action: QuickAction | undefined) => {
    if (!action) return;
    setMenu(false);
    if (action.confirm) confirm.set(action);
    else runAction(action);
  };
  effect(() => {
    if (props.page() || confirm() || composing() || actionComposing()) return;
    const inMenu = menuOpen();
    const list = inMenu
      ? choices()
      : (() => {
          const row = rows()[selected()];
          return Array.isArray(row?.actions) ? row.actions : [];
        })();
    for (const action of list) {
      // In the open menu, only bind modifier shortcuts so plain letters still filter Search actions.
      if (!action.shortcut || (inMenu && !action.shortcut.includes('+'))) continue;
      cleanup(
        keymap.bind(
          action.shortcut,
          () => {
            cancelVoice();
            selectAction(action);
          },
          { when: 'always' },
        ),
      );
    }
  });
  effect(() => {
    if (props.page() || menuOpen() || confirm() || composing()) return;
    const options = { when: 'notEditing', repeat: true } as const;
    const move = (direction: -1 | 1) => {
      navigate(direction);
      refocus();
    };
    cleanup(keymap.bind('up', () => move(-1), options));
    cleanup(keymap.bind('down', () => move(1), options));
    cleanup(keymap.bind('enter', activate, { when: 'notEditing' }));
  });
  effect(() => {
    if (!confirm()) return;
    cleanup(keymap.bind('escape', () => confirm.set(null), { when: 'always' }));
  });
  effect(() => {
    if (props.page() === null) return;
    untracked(() => {
      setMenu(false);
      confirm.set(null);
    });
  });
  effect(() => {
    props.overlay.set(Boolean(confirm()) || menuOpen() || composing());
  });
  cleanup(() => props.overlay.set(false));
  effect(() => {
    if (props.page() || confirm() || composing() || actionComposing()) return;
    cleanup(keymap.bind('mod+k', () => setMenu(!menuOpen()), { when: 'always' }));
    if (menuOpen()) {
      cleanup(keymap.bind('escape', () => setMenu(false), { when: 'always' }));
      if (actionFocused()) {
        const move = (delta: number) =>
          activeAction.set(
            Math.max(0, Math.min(visibleActions().length - 1, activeAction() + delta)),
          );
        const opts = { when: 'always', repeat: true } as const;
        cleanup(keymap.bind('up', () => move(-1), opts));
        cleanup(keymap.bind('down', () => move(1), opts));
      }
      return;
    }
    if (!inputFocused()) return;
    const options = { when: 'always' } as const;
    cleanup(keymap.bind('up', () => navigate(-1), { ...options, repeat: true }));
    cleanup(keymap.bind('down', () => navigate(1), { ...options, repeat: true }));
    cleanup(
      keymap.bind(
        'mod+enter',
        () => {
          const target = modEnterFallback();
          if (target) runFallback(target);
        },
        options,
      ),
    );
    cleanup(
      keymap.bind(
        'mod+,',
        () => {
          const tool = rows()[selected()]?.tool;
          if (tool) openSettings(tool);
        },
        options,
      ),
    );
  });
  effect(() => {
    if (props.page() || confirm() || composing() || actionComposing()) return;
    const inMenu = menuOpen();
    if (!inMenu && !inputFocused()) return;
    for (let i = 0; i < 9; i++)
      cleanup(
        keymap.bind(
          `mod+${i + 1}`,
          () =>
            inMenu
              ? selectAction(visibleActions().find(({ slot }) => slot === i)?.action)
              : runNumbered(i),
          { when: 'always' },
        ),
      );
  });
  const placeholder = () => {
    const current = props.scope();
    if (current === null) return tr('Search tools or ask Maka');
    return current.entry.placeholder ?? tr('Search {tool}', { tool: current.entry.title });
  };
  const openSettings = (tool: UiContributionRef) => {
    cancelVoice();
    failure.set(null);
    props.page.set(tool);
  };
  let returningFromSettings = false;
  const closeSettings = () => {
    returningFromSettings = true;
    props.page.set(null);
  };
  let lastResizeKey = '';
  effect(() => {
    const key = `${props.page() ? 'settings' : 'search'}:${previewer() ? 'split' : 'list'}:${props.scope()?.key ?? ''}`;
    if (
      lastResizeKey &&
      lastResizeKey !== key &&
      !reduceMotion() &&
      platform.idiom !== 'terminal'
    ) {
      LayoutAnimation.configureNext({
        duration: MOTION_TOKENS.slide,
        update: { type: 'bezier', bezier: [...MOTION_TOKENS.easeCurve] },
      });
    }
    lastResizeKey = key;
  });
  return (
    <View testID="quick-launcher-frame" style={[frameStyle(theme()), { maxHeight: MAX_HEIGHT }]}>
      <QuickPageSlide
        pageKey={() => (props.page() ? `settings:${props.page()!.key}` : 'search')}
        depth={() => (props.page() ? 1 : 0)}
      >
        <If
          when={props.page() === null}
          else={<QuickSettings quick={quick} tool={props.page()!} back={closeSettings} />}
        >
          <View desktop={{ windowDrag: true }} style={quickBarStyle}>
            <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
              <MakaMark />
            </View>
            <If when={props.scope() !== null}>
              <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
                <Button
                  emphasis="default"
                  surface="floating"
                  focusable={false}
                  fill={theme().colors.pressed}
                  accessibilityLabel={`${props.scope()!.entry.title} · ${tr('Back')}`}
                  tooltip={`${tr('Back')} (${keymap.label('escape')})`}
                  onPress={() => {
                    props.leave();
                    refocus();
                  }}
                  style={{
                    minHeight: 28,
                    height: 28,
                    paddingHorizontal: 8,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    backgroundColor: theme().colors.pressed,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                  }}
                >
                  <If
                    when={props.scope()!.entry.image?.() !== undefined}
                    else={
                      <If
                        when={props.scope()!.entry.icon === 'maka'}
                        else={
                          <Icon
                            name={props.scope()!.entry.icon as QuickIcon}
                            size={14}
                            color={scopePillText().secondary}
                          />
                        }
                      >
                        <MakaMark size={14} />
                      </If>
                    }
                  >
                    <Image
                      src={props.scope()!.entry.image!()!}
                      style={[
                        {
                          width: 14,
                          height: 14,
                          borderRadius: resolveThemeNominalRadius(theme(), 4),
                          flexShrink: 0,
                        },
                        { objectFit: 'contain' },
                      ]}
                    />
                  </If>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.small,
                      lineHeight: 16,
                      fontWeight: FONT_WEIGHTS.medium,
                      color: scopePillText().text,
                    }}
                  >
                    {props.scope()!.entry.title}
                  </Text>
                  <Icon name="close" size={12} color={scopePillText().muted} />
                </Button>
              </View>
            </If>
            <Input
              ref={input.set}
              onFocus={() => inputFocused.set(true)}
              onBlur={() => inputFocused.set(false)}
              onLayout={() => {
                if (!returningFromSettings) return;
                returningFromSettings = false;
                popup?.focus();
                refocus();
              }}
              submitBehavior="submit"
              autoFocus
              accessibilityLabel={placeholder()}
              placeholder={placeholder()}
              value={syncedValue() ?? query()}
              onSelectionChange={({ start, end }) => voiceRange.set({ start, end })}
              onCompositionChange={(event) => {
                composing.set(event.composing);
                if (event.composing) cancelVoice();
              }}
              onChange={({ value }) => {
                if (value !== query()) cancelVoice();
                if (menuOpen()) setMenu(false);
                cursor = { index: -1, draft: '', text: '' };
                failure.set(null);
                if (!props.scope() && !composing()) {
                  const matched = matchScopePrefix(
                    value,
                    entries().map((row) => ({
                      key: row.key,
                      alias: row.alias,
                      keywords: row.entry.keywords,
                      scopeable: isEntryScopeable(row.entry),
                      item: row.item,
                    })),
                    inlineScopes(),
                  );
                  if (matched) {
                    if (matched.rest === query()) {
                      // Reusing the native field leaves `value` on screen if `query` stays equal.
                      syncedValue.set(value);
                      syncedValue.set(null);
                    }
                    if (matched.kind === 'entry') {
                      props.usage.record(matched.candidate.key, props.context?.());
                    }
                    props.enter(matched.candidate.item, matched.rest);
                    return;
                  }
                }
                selection.set(null);
                query.set(value);
              }}
              onSubmit={() => {
                if (confirm() || composing()) return;
                if (voice.phase() !== 'idle') useVoice();
                else activate();
              }}
              style={{ ...quickInputStyle(), flex: 1, minWidth: 0, marginTop: 8 }}
            />
            <If when={voiceAvailable()}>
              <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
                <Button
                  emphasis="quiet"
                  surface="floating"
                  accessibilityLabel={voiceLabel()}
                  tooltip={
                    voice.phase() === 'recording' ? tr('Finish and transcribe') : voiceLabel()
                  }
                  selected={voice.phase() !== 'idle'}
                  onPress={useVoice}
                  style={{
                    minHeight: 28,
                    height: 28,
                    minWidth: 28,
                    paddingHorizontal: voice.phase() !== 'idle' ? 8 : 0,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'center',
                    gap: 4,
                  }}
                  selectedStyle={resolveSelectedRowStyle(theme())}
                >
                  <Icon
                    name="mic"
                    size={16}
                    filled={voice.phase() === 'recording'}
                    color={
                      voice.phase() === 'recording' ? floatingText().danger : floatingText().muted
                    }
                  />
                  <If when={voice.phase() !== 'idle'}>
                    <Text
                      style={{
                        color: floatingText().text,
                        fontSize: FONT_SIZES.small,
                        lineHeight: 16,
                        fontWeight: FONT_WEIGHTS.medium,
                      }}
                    >
                      {voiceLabel()}
                    </Text>
                  </If>
                </Button>
              </View>
            </If>
            <If when={barFallbacks().length > 0}>
              <Each of={barFallbacks()} key={(item) => item.key}>
                {(item) => (
                  <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center', flexShrink: 0 }}>
                    <Button
                      emphasis="quiet"
                      surface="floating"
                      accessibilityLabel={item().fallback.title}
                      onPress={() => runFallback(item())}
                      style={{
                        minHeight: 28,
                        height: 28,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolveThemeNominalRadius(theme(), PILL),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                      }}
                    >
                      <Text
                        style={{
                          color: floatingText().secondary,
                          fontSize: FONT_SIZES.small,
                          lineHeight: 16,
                          fontWeight: FONT_WEIGHTS.medium,
                        }}
                      >
                        {item().fallback.title}
                      </Text>
                      <If when={modEnterFallback()?.key === item().key}>
                        <QuickKeycap label={keymap.label('mod+enter')} />
                      </If>
                    </Button>
                  </View>
                )}
              </Each>
            </If>
          </View>
          <If when={voice.hasLivePreview()}>
            <View style={{ paddingHorizontal: 14, paddingBottom: 8 }}>
              <DictationLivePreview state={voice} compact />
            </View>
          </If>
          <View
            testID="quick-launcher-split"
            style={{
              // A content-sized launcher must also fit the overlay above its footer; in
              // split-view mode allow shrinking below MAX_LIST_HEIGHT so problem/confirm
              // banners never clip QuickFooter.
              ...(previewer()
                ? {
                    flexDirection: 'row' as const,
                    height: MAX_LIST_HEIGHT,
                    flexShrink: 1,
                    minHeight: 0,
                    overflow: 'hidden' as const,
                  }
                : {
                    flexDirection: 'column' as const,
                    minHeight: menuOpen()
                      ? Math.min(
                          MAX_LIST_HEIGHT,
                          Math.max(1, visibleActions().length) *
                            resolveMenuRowStyle(theme()).minHeight +
                            64 +
                            visibleActions().filter(({ action }) => action.startsGroup).length * 9,
                        )
                      : 0,
                  }),
              borderTopWidth: theme().geometry.lineWidth,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            <View
              style={previewer() ? { width: 264, height: '100%', minHeight: 0 } : { width: '100%' }}
            >
              <Scroll
                ref={(node) => {
                  list = node;
                }}
                onScroll={({ offset }) => {
                  scrolled = offset.y;
                }}
                style={previewer() ? { flex: 1, minHeight: 0 } : { height: listHeight() }}
                contentStyle={{
                  paddingHorizontal: 8,
                  paddingVertical: sections().length ? LIST_PADDING_Y : 0,
                }}
              >
                <Each of={sections()} key={(section: Section) => section.key}>
                  {(section) => (
                    <>
                      <If when={section().title !== null}>
                        <QuickSectionTitle title={section().title!} />
                      </If>
                      <Each of={section().rows} key={(row: Row) => row.key}>
                        {(row, index) => (
                          <LauncherRow
                            row={row()}
                            shortcut={menuOpen() ? undefined : shortcut(section().start + index())}
                            selected={selected() === section().start + index()}
                            select={
                              previewer() ? () => select(section().start + index()) : undefined
                            }
                            pressed={refocus}
                            activate={executeRow}
                          />
                        )}
                      </Each>
                    </>
                  )}
                </Each>
              </Scroll>
            </View>
            <If when={previewer() !== undefined}>
              <ResultPreview value={preview()} />
            </If>
          </View>
          <If when={problem() !== null}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 8 }}>
              <InlineCallout
                tone="danger"
                message={renderText(problem()!)}
                onDismiss={failure() !== null ? () => failure.set(null) : undefined}
              />
            </View>
          </If>
          <If when={rows().length === 0}>
            <View
              style={{
                alignItems: 'center',
                justifyContent: 'center',
                paddingHorizontal: 24,
                paddingVertical: 36,
              }}
            >
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  textAlign: 'center',
                  color: theme().colors.muted,
                }}
              >
                {quick
                  .handles()
                  .get(props.scope()?.tool.key ?? '')
                  ?.emptyMessage?.() || tr('No matches.')}
              </Text>
            </View>
          </If>
          <If when={rows().length > 0 && confirm() !== null}>
            <View
              style={{
                paddingHorizontal: 16,
                paddingVertical: 12,
                gap: 12,
                backgroundColor:
                  darkBackground(theme().surfaces.canvas.background) !== theme().dark
                    ? theme().surfaces.group.background
                    : theme().surfaces.canvas.background,
                borderTopWidth: theme().geometry.lineWidth,
                borderTopColor: theme().colors.lineSoft,
              }}
            >
              <Text
                style={{
                  ...resolveReadingTextStyle(theme()),
                  fontWeight: FONT_WEIGHTS.medium,
                  color: theme().colors.text,
                }}
              >
                {confirm()?.confirm}
              </Text>
              <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
                <SettingsButton
                  label={tr('Cancel')}
                  tone="quiet"
                  onPress={() => confirm.set(null)}
                />
                <SettingsButton
                  label={confirm()?.title ?? tr('Confirm')}
                  tone="danger"
                  onPress={() => {
                    const action = confirm();
                    confirm.set(null);
                    if (action) runAction(action);
                  }}
                />
              </View>
            </View>{' '}
          </If>
          <QuickFooter
            menuOpen={menuOpen()}
            title={rows()[selected()]?.title ?? ''}
            onAction={rows()[selected()]?.run ? activate : undefined}
            action={rows()[selected()]?.action ?? ''}
            menu={
              rows().length > 0 ? (
                <Menu
                  open={menuOpen()}
                  onOpenChange={({ open }) => {
                    if (!actionComposing()) setMenu(open);
                  }}
                  popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), width: 256 }}
                  offset={-32}
                  margin={0}
                  placement="top"
                  align="end"
                  {...dropdownMotionConfig(theme(), 'top', 'end')}
                  trigger={
                    <Button
                      emphasis="quiet"
                      surface="floating"
                      accessibilityLabel={tr('Launcher actions')}
                      selected={menuOpen()}
                      style={{
                        minHeight: 28,
                        height: 28,
                        paddingHorizontal: 8,
                        paddingVertical: 0,
                        borderRadius: resolveThemeNominalRadius(theme(), PILL),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                      }}
                      selectedStyle={resolveSelectedRowStyle(theme())}
                    >
                      <Text
                        style={{
                          color: floatingText().secondary,
                          fontSize: FONT_SIZES.small,
                          lineHeight: 16,
                          fontWeight: FONT_WEIGHTS.medium,
                        }}
                      >
                        {tr('Launcher actions')}
                      </Text>
                      <QuickKeycap label={keymap.label('mod+k')} />
                    </Button>
                  }
                >
                  <Text
                    style={{
                      ...resolveMenuLabelStyle(theme()),
                      numberOfLines: 1,
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {rows()[selected()]?.title}
                  </Text>
                  <View style={{ justifyContent: 'center', marginBottom: 4 }}>
                    <Input
                      ref={actionInput.set}
                      onFocus={() => actionFocused.set(true)}
                      onBlur={() => actionFocused.set(false)}
                      autoFocus
                      accessibilityLabel={tr('Search actions')}
                      placeholder={tr('Search actions')}
                      value={actionQuery()}
                      submitBehavior="submit"
                      onChange={({ value }) => {
                        actionQuery.set(value);
                        activeAction.set(0);
                      }}
                      onCompositionChange={({ composing }) => actionComposing.set(composing)}
                      onSubmit={() => {
                        if (!actionComposing())
                          selectAction(visibleActions()[activeAction()]?.action);
                      }}
                      style={{
                        ...resolveInputTextStyle(theme()),
                        height: 32,
                        paddingLeft: 32 - theme().geometry.lineWidth,
                        paddingRight: 8,
                        color: theme().colors.text,
                        placeholderColor: theme().colors.muted,
                        backgroundColor: theme().colors.background,
                        borderWidth: theme().geometry.lineWidth,
                        borderColor: theme().colors.line,
                        borderRadius: resolveInputBorderRadius(theme()),
                      }}
                      focusStyle={{ borderColor: theme().colors.accent }}
                    />
                    <View style={{ position: 'absolute', left: 8, pointerEvents: 'none' }}>
                      <Icon name="search" size={16} color={theme().colors.muted} />
                    </View>
                  </View>
                  <If when={!visibleActions().length}>
                    <Text style={resolveMenuLabelStyle(theme())}>{tr('No matches.')}</Text>
                  </If>
                  <Each of={visibleActions()} key={(item) => item.slot}>
                    {(item, index) => {
                      const destructive = () =>
                        Boolean(item().action.confirm || item().action.destructive);
                      const active = () => activeAction() === index();
                      const actionKeycap = () =>
                        shortcut(item().slot) ??
                        (item().action.shortcut
                          ? keymap.label(item().action.shortcut!)
                          : undefined) ??
                        (active() ? '↵' : undefined);
                      return (
                        <>
                          <If when={item().action.startsGroup}>
                            <MenuSeparator style={resolveMenuSeparatorStyle(theme())} />
                          </If>
                          <MenuItem
                            ref={(node) =>
                              effect(() => {
                                if (activeAction() === index())
                                  node.reveal({ vertical: 'nearest' });
                              })
                            }
                            accessibilityLabel={item().action.title}
                            style={{
                              ...resolveMenuRowStyle(theme()),
                              paddingVertical: 2,
                              minWidth: 184,
                              ...(active()
                                ? { backgroundColor: theme().surfaces.floating.states.hover }
                                : {}),
                            }}
                            hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                            focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                            onSelect={() => selectAction(item().action)}
                          >
                            <Icon
                              name={item().action.icon ?? 'command'}
                              size={16}
                              filled={active()}
                              color={
                                destructive()
                                  ? floatingText().danger
                                  : active()
                                    ? floatingText().text
                                    : floatingText().secondary
                              }
                            />
                            <Text
                              style={{
                                ...resolveMenuDetailTextStyle(theme()),
                                color: destructive() ? floatingText().danger : floatingText().text,
                                flex: 1,
                                minWidth: 0,
                              }}
                            >
                              {item().action.title}
                              {item().action.confirm ? '…' : ''}
                            </Text>
                            <If when={actionKeycap() !== undefined}>
                              <QuickKeycap label={actionKeycap()!} />
                            </If>
                          </MenuItem>
                        </>
                      );
                    }}
                  </Each>
                </Menu>
              ) : undefined
            }
          />
        </If>
      </QuickPageSlide>
    </View>
  );
}

function QuickToolPanel(props: {
  runtime: QuickTools['runtime'];
  tool: UiContributionRef;
  viewId: string;
  params?: unknown;
  back(): void;
  close(): void;
  enter(entryId: string, query?: string): void;
  openSession(sessionId: string, options?: QuickOpenSessionOptions): Promise<boolean>;
  openStageUri?(uri: string): Promise<boolean>;
}) {
  const theme = () => useResolvedTheme();
  // Fallback Escape binding: plugin panels mounted underneath win in LIFO order.
  cleanup(keymap.bind('escape', props.back, { when: 'always' }));
  return (
    <View style={[frameStyle(theme()), { maxHeight: MAX_HEIGHT }]}>
      {props.runtime.renderView(
        quickPanelTarget(props.tool.instance.path, props.viewId),
        quickPanelView,
        {
          params: props.params,
          back: props.back,
          close: props.close,
          enter: props.enter,
          openSession: props.openSession,
          openStageUri: props.openStageUri,
        },
      )}
    </View>
  );
}

/** Side-by-side 8px slide + opacity swap between QuickLauncher sub-pages (silent on first mount). */
function QuickPageSlide(props: { pageKey(): string; depth(): number; children: JSX.Element }) {
  const theme = () => useResolvedTheme();
  const terminal = platform.idiom === 'terminal';
  if (terminal)
    return <View style={{ width: '100%', flexShrink: 1, minHeight: 0 }}>{props.children}</View>;
  const progress = createAnimatedValue(1);
  const direction = signal<1 | -1>(1);
  let lastKey = untracked(props.pageKey);
  let lastDepth = untracked(props.depth);
  effect(() => {
    const nextKey = props.pageKey();
    const nextDepth = props.depth();
    if (nextKey === lastKey) return;
    direction.set(nextDepth < lastDepth ? -1 : 1);
    lastKey = nextKey;
    lastDepth = nextDepth;
    if (reduceMotion()) {
      progress.stop();
      progress.set(1);
      return;
    }
    progress.stop();
    progress.set(0);
    void progress.timing(1, {
      duration: MOTION_TOKENS.slide,
      easing: Easing.bezier(...MOTION_TOKENS.easeCurve),
    });
  });
  cleanup(() => progress.stop());
  return (
    <View
      style={{
        width: '100%',
        flexShrink: 1,
        minHeight: 0,
        opacity: progress,
        transform: [
          {
            translateX: progress.interpolate({
              inputRange: [0, 1],
              outputRange: [direction() * 8, 0],
            }),
          },
        ],
      }}
    >
      {props.children}
    </View>
  );
}

function QuickPopupSurface(props: {
  visible(): boolean;
  surfaceKey?: () => string;
  surfaceDepth?: () => number;
  children: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const terminal = platform.idiom === 'terminal';
  // A window that does not activate leaves the keyboard with the app in use until focused.
  const popup = desktopAvailable ? currentWindow() : null;
  const openProgress = createAnimatedValue(1);
  let wasVisible = untracked(props.visible);
  let lastSurface = untracked(() => props.surfaceKey?.() ?? '');
  effect(() => {
    const visible = props.visible();
    if (visible && popup) popup.focus();
    if (visible && !wasVisible && !terminal && !reduceMotion()) {
      openProgress.stop();
      openProgress.set(0);
      void openProgress.timing(1, {
        duration: MOTION_TOKENS.overlayEnter,
        easing: Easing.bezier(...MOTION_TOKENS.easeCurve),
      });
    } else if (!visible) {
      openProgress.stop();
      openProgress.set(1);
    }
    wasVisible = visible;
  });
  effect(() => {
    const nextSurface = props.surfaceKey?.() ?? '';
    if (lastSurface && nextSurface && nextSurface !== lastSurface && !terminal && !reduceMotion()) {
      LayoutAnimation.configureNext({
        duration: MOTION_TOKENS.slide,
        update: { type: 'bezier', bezier: [...MOTION_TOKENS.easeCurve] },
      });
    }
    lastSurface = nextSurface;
  });
  cleanup(() => openProgress.stop());
  const content = () =>
    props.surfaceKey && props.surfaceDepth ? (
      <QuickPageSlide pageKey={props.surfaceKey} depth={props.surfaceDepth}>
        {props.children}
      </QuickPageSlide>
    ) : (
      props.children
    );
  if (terminal) return <View style={{ width: '100%' }}>{content()}</View>;
  return (
    <View
      style={{
        width: '100%',
        opacity: openProgress,
        transform: [
          {
            scale: openProgress.interpolate({
              inputRange: [0, 1],
              outputRange: [MOTION_TOKENS.scaleModal, 1],
            }),
          },
          {
            translateY: openProgress.interpolate({
              inputRange: [0, 1],
              outputRange: [-MOTION_TOKENS.distanceEnter, 0],
            }),
          },
        ],
      }}
    >
      {content()}
    </View>
  );
}

export function QuickLauncher(
  props: Navigation & {
    openSystemPermissions(): void;
    openMainSession(id: string): Promise<boolean>;
    openMainStageUri(uri: string): Promise<boolean>;
    prepareUsage?: () => Promise<void>;
    currentSession(): string | null;
    opened: Signal<boolean>;
    conversing(): boolean;
    conversation(): JSX.Element;
    /** Closes the popup once a conversation in it has saved its draft. */
    close(): Promise<boolean>;
    closed(): void;
    quick: QuickTools;
    registerTrayLauncher?: (controls: {
      toggle(options?: TrayLauncherToggleOptions): void;
      launch(key: string): void;
    }) => () => void;
  },
) {
  const theme = () => useResolvedTheme();
  const { quick } = props;
  const { commands, handles } = quick;
  useLocalDayClock(() => props.opened() && quick.enabled() && lifecycle() !== 'background');
  const failure = signal<ReturnType<typeof errorText> | null>(null);
  const usage = createUsageStore(props.prepareUsage);
  const launcherOverlay = signal(false);
  const frontmostApp = signal<string | null>(null);
  const openAt = signal(Date.now());
  const navigation = createNavigationGuard();
  const inputs = signal<string[]>([]);
  const historyKey = 'maka.quick-launcher.search-history';
  let saves = Storage.getItem(historyKey)
    .then((raw) => {
      const saved: unknown = raw ? JSON.parse(raw) : [];
      if (Array.isArray(saved))
        inputs.set(
          [
            ...new Set([...saved.filter((x): x is string => typeof x === 'string'), ...inputs()]),
          ].slice(-50),
        );
    })
    .catch((reason) => failure.set(errorText(reason, 'Could not load or save launcher history.')));
  const remember = (text: string) => {
    if (!text.trim()) return;
    inputs.set(rememberInput(inputs(), text));
    saves = saves
      .then(() => Storage.setItem(historyKey, JSON.stringify(inputs())))
      .catch((reason) =>
        failure.set(errorText(reason, 'Could not load or save launcher history.')),
      );
  };
  const page = signal<UiContributionRef | null>(null);
  const query = signal('');
  const panelBlurred = signal(false);
  const frontmost = createFrontmostTracker({
    host,
    setApp: (app) => frontmostApp.set(app),
    setOpenAt: (at) => openAt.set(at),
    isActive: () => untracked(props.opened) && untracked(quick.enabled) && !untracked(panelBlurred),
  });
  cleanup(frontmost.clear);
  const listenOnOpen = signal<VoiceRequest>(null);
  const selection = signal<RowSelection>(null);

  // Tools live as long as the app, not the popup, so their commands run from shortcuts too.
  const tools = computed(() => quick.tools().filter(quick.toolEnabled));
  const toolIdentity = (item: UiContributionRef) =>
    JSON.stringify([item.instance.instance, item.id]);
  const hasActiveTool = (target: UiContributionRef) =>
    tools().some((item) => toolIdentity(item) === toolIdentity(target));
  const hasPanelContribution = (target: UiContributionRef, id: string) =>
    hasQuickPanelContribution(
      quick.runtime.contributions(),
      target.instance.path,
      id,
      quickPanelView.id,
    );
  const inlineScopes = computed(() => collectInlineScopes(quick));
  const tool = signal<ToolScope | null>(null);
  const scope = computed<ToolEntry | null>(() => {
    const current = tool();
    if (!current) return null;
    const targetId = toolIdentity(current.entry.tool);
    const live =
      quick
        .entries()
        .find(
          (candidate) =>
            toolIdentity(candidate.tool) === targetId &&
            candidate.entry.id === current.entry.entry.id,
        ) ??
      inlineScopes().find(
        (candidate) =>
          toolIdentity(candidate.item.tool) === targetId &&
          candidate.item.entry.id === current.entry.entry.id,
      )?.item;
    if (live) return live;
    const liveTool = tools().find((item) => toolIdentity(item) === targetId);
    if (liveTool && !quick.handles().has(liveTool.key)) {
      return { ...current.entry, tool: liveTool };
    }
    return null;
  });
  effect(() => {
    const current = tool();
    if (!current) return;
    const targetId = toolIdentity(current.entry.tool);
    const liveTool = tools().find((item) => toolIdentity(item) === targetId);
    if (!quick.enabled() || !liveTool) {
      untracked(() => leave());
      return;
    }
    if (quick.handles().has(liveTool.key) && scope() === null) {
      untracked(() => leave());
    }
  });
  type Panel = { id: number; tool: UiContributionRef; viewId: string; params?: unknown };
  let panelGeneration = 0;
  const panel = signal<Panel | null>(null);
  const back = () => panel.set(null);
  // Drop open tool panels or settings pages if their tool is disabled or reloaded away.
  effect(() => {
    clearUnavailableQuickToolSurfaces({
      enabled: quick.enabled,
      hasActiveTool,
      hasPanel: hasPanelContribution,
      hasSettings: (target) => quick.configurable(target),
      panel,
      clearPanel: back,
      page,
      clearPage: () => page.set(null),
    });
  });
  const focused = () => props.opened() && !panelBlurred();
  const commandHeld = signal(false);
  if (supportsLauncherCommand(platform.os)) {
    const watcher = watchLauncherCommand(shell, (held) => commandHeld.set(held), false);
    cleanup(watcher.close);
    effect(() => watcher.focus(focused() && quick.enabled() && !props.conversing() && !panel()));
  }

  const enter = (entry: ToolEntry, text: string) =>
    batch(() => {
      const previous = tool()?.previous ?? {
        query: query(),
        selection: selection(),
      };
      tool.set({ entry, previous });
      query.set(text);
      selection.set(null);
      failure.set(null);
    });
  const leave = () =>
    batch(() => {
      const current = tool();
      if (current === null) return;
      tool.set(null);
      query.set(current.previous.query);
      selection.set(current.previous.selection);
      failure.set(null);
    });

  const clearSurface = () => {
    listenOnOpen.set(null);
    back();
    failure.set(null);
    page.set(null);
  };
  const surfaceHost = {
    enabled: quick.enabled,
    opened: props.opened,
    conversing: props.conversing,
    close: props.close,
    show: () => show(null),
    clearSurface,
    batch,
  };
  const enterToolEntry = (target: UiContributionRef, id: string, text = '') => {
    const entry =
      quick
        .entries()
        .find((row) => toolIdentity(row.tool) === toolIdentity(target) && row.entry.id === id) ??
      inlineScopes().find(
        (row) => toolIdentity(row.item.tool) === toolIdentity(target) && row.item.entry.id === id,
      )?.item;
    if (entry) enter(entry, text);
  };
  const openTool = (target: UiContributionRef) => {
    void openQuickToolSurface(
      surfaceHost,
      () => quick.enabled() && hasActiveTool(target),
      () => {},
    );
  };
  const openToolSettings = (target: UiContributionRef) => {
    void openQuickToolSettings(target, {
      ...surfaceHost,
      hasPage: (current) =>
        quick.enabled() && hasActiveTool(current) && quick.page(current) !== undefined,
      setPage: (current) => page.set(current),
    });
  };
  const openToolPanel = (
    target: UiContributionRef,
    viewId: string,
    options?: QuickPanelOptions,
  ): boolean | Promise<boolean> =>
    openQuickToolPanel(
      target,
      viewId,
      {
        ...surfaceHost,
        canOpen: (current, id) =>
          quick.enabled() && hasActiveTool(current) && hasPanelContribution(current, id),
        setPanel: (next) => panel.set({ ...next, id: ++panelGeneration }),
      },
      options,
    );
  const openToolSession = async (
    target: UiContributionRef,
    sessionId: string,
    options?: QuickOpenSessionOptions,
  ): Promise<boolean> => {
    const id = sessionId.trim();
    if (!id || !quick.enabled() || !hasActiveTool(target)) return false;
    const lease = navigation.acquire();
    if (!lease) return false;
    const active = () =>
      lease.isCurrent() &&
      props.opened() &&
      !props.conversing() &&
      quick.enabled() &&
      hasActiveTool(target);
    try {
      if (options?.target === 'main') {
        return await props.openMainSession(id);
      }
      if (!active()) return false;
      if (!(await props.vacate(id))) return false;
      if (!active()) return false;
      let message = options?.initialMessage;
      if (message && options?.preserveDraft) {
        const session = host.session(id);
        const draft = await loadDraft(session);
        if (!active()) return false;
        // A saved draft is unfinished work and a slash command needs the composer: neither is sent.
        if (
          hasComposerContent(draft.text, draft.attachments, draft.quotes) ||
          message.startsWith('/')
        ) {
          await saveDraft(session, draft.revision, {
            text: draft.text.trim() ? `${draft.text}\n\n${message}` : message,
            attachments: draft.attachments,
            quotes: draft.quotes,
          });
          // The draft holds it now; a retry after refused navigation must not append it again.
          if (query().trim() === message) query.set('');
          message = undefined;
          if (!active()) return false;
        }
      }
      let opened = false;
      batch(() => {
        if (!props.open(id, message)) return;
        back();
        page.set(null);
        opened = true;
      });
      return opened;
    } finally {
      lease.release();
    }
  };
  const stageToolBakaDraft = async (
    target: UiContributionRef,
    draft: QuickBakaDraftInput,
  ): Promise<boolean> => {
    const canStart =
      props.opened() && !props.conversing() && quick.enabled() && hasActiveTool(target);
    if (!canStart) return false;
    const lease = navigation.acquire();
    if (!lease) return false;
    const active = () =>
      lease.isCurrent() &&
      props.opened() &&
      !props.conversing() &&
      quick.enabled() &&
      hasActiveTool(target);
    try {
      return await stageBakaDraft(draft, {
        isActive: active,
        openBakaSession: async () => {
          const observed = (await host.control('openBaka', {})) as { reply: unknown };
          const result = roomResult<Output<'agent', 'openBaka'>>(observed.reply);
          if (result.kind !== 'opened') throw Error(result.reason);
          return result.sessionId;
        },
        vacate: props.vacate,
        loadDraft: (sessionId) => loadDraft(host.session(sessionId)),
        saveDraft: (sessionId, revision, edit) =>
          saveDraft(host.session(sessionId), revision, edit),
        beginIntake: (sessionId, intake) => host.session(sessionId).beginIntake(intake),
        open: (sessionId) => {
          let opened = false;
          batch(() => {
            if (!props.open(sessionId, undefined)) return;
            back();
            page.set(null);
            opened = true;
          });
          return opened;
        },
        onPartialFailure: (failed) => {
          const files = failed.map((item) => item.name ?? item.error).join(', ');
          getToastStore().show({
            tone: 'warning',
            message: tr('Could not attach: {files}', { files }),
          });
        },
      });
    } finally {
      lease.release();
    }
  };
  const openToolStageUri = async (target: UiContributionRef, uri: string): Promise<boolean> => {
    const trimmed = uri.trim();
    if (!trimmed || !quick.enabled() || !hasActiveTool(target)) return false;
    const lease = navigation.acquire();
    if (!lease) return false;
    try {
      return await props.openMainStageUri(trimmed);
    } finally {
      lease.release();
    }
  };
  function renderPanel(current: Panel) {
    return (
      <QuickToolPanel
        runtime={quick.runtime}
        tool={current.tool}
        viewId={current.viewId}
        params={current.params}
        back={back}
        close={() => {
          back();
          void props.close();
        }}
        enter={(id, text) =>
          batch(() => {
            back();
            enterToolEntry(current.tool, id, text);
          })
        }
        openStageUri={async (uri) => {
          const opened = await openToolStageUri(current.tool, uri);
          if (opened && untracked(panel)?.id === current.id) back();
          return opened;
        }}
        openSession={(sessionId, options) => openToolSession(current.tool, sessionId, options)}
      />
    );
  }
  const toolView = (tool: UiContributionRef) => {
    cleanup(() => {
      const remaining = new Map(handles());
      remaining.delete(tool.key);
      handles.set(remaining);
    });
    return quick.runtime.renderView(
      { path: tool.instance.path, id: tool.id },
      quickToolView,
      {
        query: () => {
          const entered = scope();
          if (!entered) return query();
          if (toolIdentity(entered.tool) !== toolIdentity(tool)) return '';
          const lead = entered.entry.keywords[0];
          return lead ? `${lead} ${query()}` : query();
        },
        startDictation: async () => {
          if (!supportsDictation()) return;
          await dictationPreferences.initialize();
          if (!quick.enabled() || !hasActiveTool(tool)) return;
          if (dictationPreferences.enabled()) show(null, 'manual');
          else
            await openQuickToolSurface(
              surfaceHost,
              () => hasActiveTool(tool) && quick.page(tool) !== undefined,
              () => page.set(tool),
            );
        },
        open: () => openTool(tool),
        openSettings: () => openToolSettings(tool),
        openPanel: (viewId, options) => openToolPanel(tool, viewId, options),
        openSession: (sessionId, options) => openToolSession(tool, sessionId, options),
        stageBakaDraft: (draft) => stageToolBakaDraft(tool, draft),
        openStageUri: (uri) => openToolStageUri(tool, uri),
        currentSession: props.currentSession,
        visible: props.opened,
        activeEntry: () => {
          const entered = scope();
          return entered && toolIdentity(entered.tool) === toolIdentity(tool)
            ? entered.entry.id
            : null;
        },
        openSystemPermissions: props.openSystemPermissions,
        enter: (id, text) => enterToolEntry(tool, id, text),
        close: () => {
          void props.close();
        },
        report: (reason) =>
          failure.set(errorText(reason, 'Could not run {tool}.', { tool: quick.title(tool) })),
        attach: (handle) => handles.set(new Map(handles()).set(tool.key, handle)),
      },
      { loading: false },
    );
  };
  let lastBlurCloseAt: number | null = null;
  const show = (entered: ToolEntry | null, listen: VoiceRequest = null) => {
    lastBlurCloseAt = null;
    navigation.bump();
    if (!untracked(props.opened)) void frontmost.refresh();
    batch(() => {
      panelBlurred.set(false);
      listenOnOpen.set(listen);
      query.set('');
      selection.set(null);
      tool.set(null);
      back();
      failure.set(null);
      page.set(null);
      if (entered !== null) enter(entered, '');
      props.opened.set(true);
    });
  };
  const toggle = (options?: TrayLauncherToggleOptions) => {
    if (!untracked(quick.enabled)) return;
    if (untracked(props.opened)) {
      lastBlurCloseAt = null;
      void props.close();
      return;
    }
    if (options?.fromTrayClick && shouldSuppressTrayLauncherReopen(lastBlurCloseAt, Date.now())) {
      lastBlurCloseAt = null;
      return;
    }
    show(null, 'automatic');
  };
  let wasVisible = false;
  effect(() => {
    const isVisible = props.opened() && quick.enabled();
    if (wasVisible && !isVisible) {
      navigation.bump();
      inputSourcePreferences.onQuickLauncherClose();
    }
    wasVisible = isVisible;
    frontmost.sync(props.opened(), quick.enabled());
  });
  cleanup(() => {
    if (wasVisible) {
      wasVisible = false;
      inputSourcePreferences.onQuickLauncherClose();
    }
  });
  /** A command's shortcut: runs it, or opens the launcher inside its tool. */
  const launch = (key: string) => {
    if (!untracked(quick.enabled)) return;
    const found = untracked(quick.entries).find((item) => item.key === key);
    if (!found) return;
    if (found.entry.run) {
      const capture = untracked(props.opened) ? frontmost.currentOrCapture() : frontmost.capture();
      found.entry.run();
      void capture.then((app) => usage.record(key, { app }));
      return;
    }
    show(found);
    void frontmost.currentOrCapture().then((app) => usage.record(key, { app }));
  };
  if (props.registerTrayLauncher) {
    cleanup(props.registerTrayLauncher({ toggle, launch }));
  }
  const shortcutCoordinator = createShortcutCoordinator(GlobalShortcut);
  const typingShortcut = computed(() => realtime.preferences().typing);
  const availableToLauncher = ({ shortcut }: ShortcutBindingTarget) =>
    !sameShortcut(shortcut, typingShortcut(), platform.os === 'macos');
  const callShortcut = computed(() =>
    realtime.preferences().enabled ? realtime.preferences().call : null,
  );
  const buildShortcutTargets = (
    enabled: boolean,
    launcherShortcut: string,
    commandList: readonly { key: string; shortcut: string }[],
  ): ShortcutBindingTarget[] => {
    const targets: ShortcutBindingTarget[] = [];
    const call = callShortcut();
    if (call) {
      targets.push({
        shortcut: call,
        field: 'bakaRealtime.call',
        ownerId: 'bakaRealtime',
        onPress: realtime.toggle,
      });
    }
    if (!enabled) return targets;
    targets.push({
      shortcut: launcherShortcut,
      field: 'launcherShortcut',
      ownerId: 'launcher',
      onPress: () => toggle(),
    });
    for (const item of commandList) {
      targets.push({
        shortcut: item.shortcut,
        field: `commands.${item.key}.shortcut`,
        ownerId: `command:${item.key}`,
        onPress: () => launch(item.key),
      });
    }
    return targets;
  };
  cleanup(
    registerQuickToolsShortcutReconciler((next, changedFields) => {
      const attachedKeys = new Set(untracked(quick.entries).map((item) => item.key));
      const enabledTools = untracked(() => quick.tools().filter(quick.toolEnabled));
      const allAttached =
        untracked(quick.ready) && untracked(quick.attached).length >= enabledTools.length;
      const commandTargets = Object.entries(next.commands ?? {}).flatMap(([key, choice]) =>
        choice?.shortcut &&
        !untracked(() => commands.disabled(key)) &&
        (!allAttached || attachedKeys.has(key))
          ? [{ key, shortcut: choice.shortcut }]
          : [],
      );
      const requiredFields =
        !changedFields || changedFields.has('toolsEnabled') ? undefined : changedFields;
      const targets = buildShortcutTargets(
        next.toolsEnabled,
        next.launcherShortcut,
        commandTargets,
      );
      const conflicts = targets.flatMap(({ ownerId, shortcut, field }) => {
        if (ownerId === 'bakaRealtime' || (requiredFields && !requiredFields.has(field))) return [];
        const detail = realtimeConflict(shortcut);
        return detail ? [{ field, shortcut, detail, reason: 'registration_failed' as const }] : [];
      });
      if (conflicts.length) return Promise.resolve(conflicts);
      return shortcutCoordinator.applyTransactional(
        targets.filter(availableToLauncher),
        (shortcut, problem) => commands.registered(shortcut, problem),
        requiredFields,
      );
    }),
  );
  cleanup(() => {
    void shortcutCoordinator.clearAll();
  });
  // Only a change of the shortcuts themselves registers them again.
  const bound = computed(() => {
    if (!quick.enabled()) return '';
    const enabledTools = quick.tools().filter(quick.toolEnabled);
    const allAttached = quick.ready() && quick.attached().length >= enabledTools.length;
    if (!allAttached) {
      // Keep non-disabled shortcuts registered while newly enabled tool views are still mounting.
      return commands
        .boundShortcuts()
        .map(({ key, shortcut }) => `${shortcut}\t${key}`)
        .join('\n');
    }
    return quick
      .entries()
      .flatMap(({ key }) => {
        const shortcut = commands.choice(key)?.shortcut;
        return shortcut ? [`${shortcut}\t${key}`] : [];
      })
      .join('\n');
  });
  effect(() => {
    if (!quick.enabled() && untracked(props.opened)) {
      void props.close();
    }
    const commandTargets = bound()
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        const [shortcut, key] = line.split('\t') as [string, string];
        return { key, shortcut };
      });
    void shortcutCoordinator.sync(
      buildShortcutTargets(quick.enabled(), commands.launcher(), commandTargets).filter(
        availableToLauncher,
      ),
      (shortcut, problem) => commands.registered(shortcut, problem),
    );
  });
  effect(() => {
    if (props.opened() && quick.enabled()) void quick.ensureStarted();
  });
  return (
    <>
      <Each of={quick.enabled() ? tools() : []} key={(tool: UiContributionRef) => tool.key}>
        {(tool) => toolView(tool())}
      </Each>
      <Window
        id="quick-launcher"
        kind="popup"
        title={tr('Ask Maka')}
        activate={false}
        level="aboveDock"
        transparent
        restoreBounds
        defaultPosition="center"
        defaultSize={{ width: 680, height: 400 }}
        maxSize={{ width: 680, height: MAX_HEIGHT }}
        sizeToContent="height"
        // Escape stops a running reply, and every way out has to save the draft first. In a tool's
        // settings Escape goes back, and a picker the page opens must not close it.
        closeOnEscape={
          !launcherOverlay() &&
          !props.conversing() &&
          !holdDictation.active() &&
          page() === null &&
          scope() === null &&
          panel() === null
        }
        // Like Raycast, quickPanelView dismisses on blur; QuickSettings stays open.
        closeOnBlur={!props.conversing() && page() === null}
        onFocusChange={({ focused }) => {
          panelBlurred.set(!focused);
          if (focused && untracked(props.opened) && untracked(quick.enabled)) {
            inputSourcePreferences.onQuickLauncherFocus();
          } else if (!focused) {
            inputSourcePreferences.onQuickLauncherBlur();
          }
          if (!focused) frontmost.clear();
          // Keep the conversation mounted until its pending draft has been saved.
          if (!focused && props.opened() && props.conversing()) {
            lastBlurCloseAt = Date.now();
            void props.close();
          }
        }}
        closeOnPress={!props.conversing()}
        onClosePress={() => void props.close()}
        open={props.opened() && quick.enabled()}
        onOpenChange={({ open, reason }) => {
          if (open) return;
          if (reason === 'blur') lastBlurCloseAt = Date.now();
          navigation.bump();
          frontmost.clear();
          listenOnOpen.set(null);
          panelBlurred.set(true);
          back();
          page.set(null);
          tool.set(null);
          props.closed();
        }}
      >
        <holdDictationWindowContext.Provider value="quick-launcher">
          <QuickPopupSurface
            visible={() => props.opened() && quick.enabled()}
            surfaceKey={() =>
              props.conversing()
                ? 'conversing'
                : panel() !== null
                  ? `panel:${panel()!.id}`
                  : 'launcher'
            }
            surfaceDepth={() => (props.conversing() || panel() !== null ? 1 : 0)}
          >
            <If
              when={props.conversing()}
              else={
                <If
                  when={panel() !== null}
                  else={
                    <Launcher
                      overlay={launcherOverlay}
                      history={inputs}
                      remember={remember}
                      quick={quick}
                      usage={usage}
                      focused={focused}
                      commandHeld={commandHeld}
                      listenOnOpen={listenOnOpen}
                      query={query}
                      failure={failure}
                      page={page}
                      scope={scope}
                      inlineScopes={inlineScopes}
                      selection={selection}
                      enter={enter}
                      leave={leave}
                      context={() => ({ app: frontmostApp(), now: openAt() })}
                    />
                  }
                >
                  <Each of={panel() ? [panel()!] : []} key={(current) => String(current.id)}>
                    {(current) => renderPanel(current())}
                  </Each>
                </If>
              }
            >
              <View style={[frameStyle(theme()), { maxHeight: MAX_HEIGHT }]}>
                {props.conversation()}
              </View>
            </If>
            <If when={props.opened() && quick.enabled()}>
              <Toaster top={12} right={12} maxWidth={340} />
            </If>
          </QuickPopupSurface>
        </holdDictationWindowContext.Provider>
      </Window>
    </>
  );
}
