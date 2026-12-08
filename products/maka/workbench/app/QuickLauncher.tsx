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
  Clipboard,
  cleanup,
  computed,
  effect,
  Image,
  keymap,
  openUrl,
  host as shell,
  platform,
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
import { Input, Menu, MenuItem, MenuSeparator } from 'nsh/base';
import { supportsLauncherCommand, watchLauncherCommand } from './launcherCommand';
import { inputEditor } from './ComposerEditor';
import { attachDictation } from './InlineDictation';
import { dictationPreferences, supportsDictation } from './dictationPreferences';
import { InlineCallout, Toaster } from './Feedback';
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
  type QuickFallback,
  type QuickIcon,
  type QuickAction,
  type QuickOpenSessionOptions,
  type QuickPanelOptions,
  type QuickPreview,
  type QuickTextEditor,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { matchOf } from '../../../../plugins/shared/quick-search';
import { Icon } from './Icon';
import { loadDraft, saveDraft } from './host';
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
import { SettingsEditor } from './SettingsField';
import { SettingsButton } from './SettingsPage';
import { toolStoragePath, type ToolEntry } from './QuickCommands';
import { entryMatch } from './quick-commands';
import {
  quickPluginName,
  QuickToolSettings,
  createToolNavigation,
  type QuickTools,
} from './QuickTools';
import {
  clipboardFingerprint,
  createQuickContextSession,
  findBarFallback,
  type ClipboardIntent,
} from './quick-context';
import {
  composeHomeRecommendations,
  hasLegacyLibraryItemUsage,
  LEGACY_LIBRARY_ITEMS_KEY,
  selectedRowIndex,
  type RowSelection,
  isFrequent,
  migrateUsage,
  parseLibraryToolKinds,
  parseUsage,
  ranked,
  recommended,
  recordUse,
  type Usage,
  type UsageContext,
} from './quick-results';
import { errorText, renderText } from './text';
import {
  Button,
  bodyTextStyle,
  C,
  floatingStyle,
  inputBorderRadius,
  inputTextStyle,
  lineWidth,
  menuDetailTextStyle,
  menuLabelStyle,
  menuRowHoverStyle,
  menuRowStyle,
  menuSeparatorStyle,
  PILL,
  radius,
  selectedRowStyle,
  textTooltip,
  titleTextStyle,
  topHighlightStyle,
  fontSizes,
  fontWeights,
  secondaryTextStyle,
} from './ui';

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

const frameStyle = () =>
  ({
    backgroundColor: C.floating,
    borderRadius: radius(16),
    borderWidth: lineWidth(),
    borderColor: C.lineSoft,
    ...topHighlightStyle(),
    overflow: 'hidden',
  }) as const;

type UsageStore = {
  current(): Usage;
  loaded(): boolean;
  record(key: string, context?: UsageContext): void;
  failure(): ReturnType<typeof errorText> | null;
};

function createUsageStore(): UsageStore {
  const usage = signal<Usage>({});
  const loaded = signal(false);
  const failure = signal<ReturnType<typeof errorText> | null>(null);
  const report = (reason: unknown) =>
    failure.set(errorText(reason, 'Could not load or save launcher history.'));
  let saving: Promise<void> = Promise.resolve();
  let recorded = false;
  Storage.getItem(USAGE_KEY)
    .then(async (stored) => {
      const parsed = parseUsage(stored);
      let libraryKinds: ReturnType<typeof parseLibraryToolKinds> | null = null;
      if (hasLegacyLibraryItemUsage(parsed)) {
        try {
          libraryKinds = parseLibraryToolKinds(await Storage.getItem(LEGACY_LIBRARY_ITEMS_KEY));
        } catch {
          libraryKinds = null;
        }
      }
      const { value, migrated } = migrateUsage(parsed, libraryKinds);
      batch(() => {
        if (!recorded) usage.set(value);
        loaded.set(true);
      });
      if (migrated && !recorded) {
        const serialized = JSON.stringify(value);
        saving = saving
          .then(() => Storage.setItem(USAGE_KEY, serialized))
          .then(() => failure.set(null), report);
      }
    })
    .catch(report);
  return {
    current: usage,
    loaded,
    failure,
    record(key, context) {
      recorded = true;
      const next = recordUse(usage(), key, Date.now(), context);
      usage.set(next);
      const value = JSON.stringify(next);
      saving = saving
        .then(() => Storage.setItem(USAGE_KEY, value))
        .then(() => failure.set(null), report);
    },
  };
}

type Row = {
  actions?: (() => Promise<readonly QuickAction[]>) | undefined;
  itemId?: string;
  privateQuery?: boolean | undefined;
  key: string;
  icon: QuickIcon | 'maka';
  image?: (() => string | undefined) | undefined;
  title: string;
  pluginName?: string | undefined;
  detail?: string | undefined;
  trailing?: string | undefined;
  badge?: string | undefined;
  recommendedAt?: number | undefined;
  unread?: boolean;
  action: string;
  /** The tool behind the row, whose settings the row opens. */
  tool?: UiContributionRef | undefined;
  run(): void;
};

type Section = {
  key: string;
  title: string | null;
  rows: readonly Row[];
  start: number;
};

function LauncherRow(props: {
  row: Row;
  shortcut?: string | undefined;
  selected: boolean;
  select?: (() => void) | undefined;
  pressed(): void;
  activate(row: Row): void;
}) {
  return (
    <QuickRow
      label={[
        props.row.action,
        props.row.title,
        props.row.pluginName,
        props.row.unread ? props.row.detail : undefined,
      ]
        .filter(Boolean)
        .join(' ')}
      title={props.row.title}
      pluginName={props.row.pluginName}
      detail={props.select ? undefined : props.row.detail}
      trailing={props.select || props.shortcut ? undefined : props.row.trailing}
      badge={props.shortcut ?? props.row.badge}
      icon={props.row.icon}
      image={props.row.image?.()}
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
  return (
    <View
      style={{
        flex: 1,
        minWidth: 0,
        padding: 16,
        gap: 12,
        backgroundColor: C.chrome,
        borderLeftWidth: lineWidth(),
        borderColor: C.lineSoft,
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
                borderRadius: radius(8),
                borderWidth: lineWidth(),
                borderColor: C.lineSoft,
                backgroundColor: C.sheet,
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
            <Scroll style={{ maxHeight: props.value?.image ? 48 : '100%' }}>
              <Text style={{ ...bodyTextStyle, color: C.text, userSelect: 'text' }}>
                {props.value?.text}
              </Text>
            </Scroll>
          </If>
        </View>
        <If when={(props.value?.fields?.length ?? 0) > 0}>
          <View
            style={{
              gap: 4,
              paddingTop: 12,
              borderTopWidth: lineWidth(),
              borderColor: C.lineSoft,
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
                      fontSize: fontSizes.small,
                      lineHeight: 16,
                      color: C.muted,
                      flexShrink: 0,
                    }}
                  >
                    {field().label}
                  </Text>
                  <Text
                    style={{
                      fontSize: fontSizes.small,
                      lineHeight: 16,
                      fontWeight: fontWeights.medium,
                      color: C.secondary,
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
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          height: 52,
          paddingLeft: 12,
          paddingRight: 16,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
      >
        <Button
          accessibilityLabel={navigation.inner()?.backLabel?.() ?? tr('Back')}
          tooltip={textTooltip(() => tr('Back'))}
          disabled={busy()}
          onPress={back}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(PILL),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="back" color={C.muted} size={16} />
        </Button>
        <Text
          style={[
            {
              ...titleTextStyle,
              flex: 1,
              minWidth: 0,
              color: C.text,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {navigation.inner()?.title() ?? props.quick.title(props.tool)}
        </Text>
        <If when={action() !== null}>
          <Button
            accessibilityLabel={action()!.label}
            disabled={busy() || action()!.disabled === true}
            onPress={() => action()!.run()}
            style={{
              height: 28,
              paddingHorizontal: 12,
              borderRadius: radius(PILL),
              justifyContent: 'center',
            }}
          >
            <Text
              style={{
                fontSize: fontSizes.secondary,
                lineHeight: 18,
                fontWeight: fontWeights.medium,
                color: C.accentText,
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
  selection: Signal<RowSelection>;
  enter(item: ToolEntry, text: string): void;
  leave(): void;
  context?: (() => UsageContext) | undefined;
  clipboardIntent?: (() => ClipboardIntent | null) | undefined;
  dismissClipboard?: ((fingerprints: readonly string[]) => void) | undefined;
  close?: (() => void) | undefined;
}) {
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
            pluginName,
            detail: item.detail,
            trailing: item.source === pluginName ? undefined : item.source,
            action: item.action,
            tool: quick.configurable(tool) ? tool : undefined,
            match: item.match,
            recommendedAt: item.recommendedAt,
            unread: item.recommendedAt !== undefined,
            remembered: item.remembered === true,
            run() {
              if (item.remembered) props.usage.record(key, props.context?.());
              item.run();
            },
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
      const word = choice?.alias ?? entry.keywords[0]!;
      return {
        key,
        item,
        entry,
        alias: choice?.alias,
        icon: entry.icon,
        title: entry.title,
        pluginName: quickPluginName(tool),
        badge: word,
        detail: entry.detail,
        image: entry.image,
        unread: entry.unread,
        // As Raycast does: the kind of row, after its shortcut.
        trailing: choice?.shortcut
          ? `${keymap.label(choice.shortcut)}   ${tr('Command')}`
          : (entry.trailing ?? tr('Command')),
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
  const home = computed(() => query().trim() === '' && props.scope() === null);
  const fallbacks = computed(() => {
    const text = query().trim();
    if (props.scope() !== null || !text) return [];
    return quick.attached().flatMap(({ tool, handle }) =>
      (handle.fallbacks?.(text) ?? []).map((fallback) => ({
        key: `${tool.key}/fallback/${fallback.id}`,
        tool,
        handle,
        fallback,
      })),
    );
  });
  const barFallbacks = computed(() =>
    fallbacks().filter(({ fallback }) => (fallback.placement ?? 'bar') === 'bar'),
  );
  const modEnterFallback = computed(() =>
    fallbacks().find(({ fallback }) => fallback.shortcut === 'mod+enter'),
  );
  const copyClipboardOutput = (text: string, fingerprints: readonly string[]) => {
    void Clipboard.writeText(text).then(
      () => {
        props.dismissClipboard?.(fingerprints);
        props.close?.();
      },
      (reason) => failure.set(errorText(reason, 'Could not copy to the clipboard.')),
    );
  };
  const clipboardRow = computed((): Row | null => {
    if (!home()) return null;
    const intent = props.clipboardIntent?.() ?? null;
    if (intent === null) return null;
    const dismissAction: QuickAction = {
      icon: 'close',
      title: tr('Dismiss suggestion'),
      startsGroup: true,
      run: () => props.dismissClipboard?.([intent.fingerprint]),
    };
    switch (intent.kind) {
      case 'url': {
        const summaryPrompt = tr('Summarize this webpage: {url}', { url: intent.url });
        const summaryFallback = findBarFallback(quick.attached(), summaryPrompt);
        return {
          key: `clipboard-intent/url/${intent.fingerprint}`,
          icon: 'link',
          title: tr('Open copied link'),
          detail: `${intent.displayHost}${intent.displayPath}`,
          trailing: tr('Clipboard'),
          action: tr('Open URL'),
          actions: async () => [
            ...(summaryFallback
              ? [
                  {
                    icon: 'command' as const,
                    title: tr('Summarize URL'),
                    run: () => {
                      props.dismissClipboard?.([intent.fingerprint]);
                      summaryFallback.fallback.run(summaryPrompt);
                    },
                  },
                ]
              : []),
            {
              icon: 'copy',
              title: tr('Copy URL'),
              run: () => copyClipboardOutput(intent.url, [intent.fingerprint]),
            },
            dismissAction,
          ],
          run: () => {
            props.dismissClipboard?.([intent.fingerprint]);
            void openUrl(intent.url).then(
              ({ opened }) => {
                if (opened) props.close?.();
                else failure.set(errorText(null, 'The link could not be opened'));
              },
              (reason) => failure.set(errorText(reason, 'The link could not be opened')),
            );
          },
        };
      }
      case 'json': {
        const detail =
          intent.rootType === 'array'
            ? tr('{count} items · Copy formatted JSON', { count: intent.entryCount })
            : tr('{count} keys · Copy formatted JSON', { count: intent.entryCount });
        return {
          key: `clipboard-intent/json/${intent.fingerprint}`,
          icon: 'snippet',
          title: tr('Format JSON from clipboard'),
          detail,
          trailing: tr('Clipboard'),
          action: tr('Copy formatted'),
          actions: async () => [
            {
              icon: 'copy',
              title: tr('Copy minified JSON'),
              run: () =>
                copyClipboardOutput(intent.minified, [
                  intent.fingerprint,
                  clipboardFingerprint(intent.minified),
                ]),
            },
            dismissAction,
          ],
          run: () =>
            copyClipboardOutput(intent.formatted, [
              intent.fingerprint,
              clipboardFingerprint(intent.formatted),
            ]),
        };
      }
      case 'timestamp':
        return {
          key: `clipboard-intent/timestamp/${intent.fingerprint}`,
          icon: 'calculator',
          title: tr('Convert timestamp'),
          detail: `${intent.local} · ${intent.iso}`,
          trailing: tr('Clipboard'),
          action: tr('Copy ISO time'),
          actions: async () => [
            {
              icon: 'copy',
              title: tr('Copy local time'),
              run: () => copyClipboardOutput(intent.local, [intent.fingerprint]),
            },
            dismissAction,
          ],
          run: () => copyClipboardOutput(intent.iso, [intent.fingerprint]),
        };
      case 'error': {
        const prompt = tr('Explain this error and suggest how to fix it:\n\n{error}', {
          error: intent.text,
        });
        const barFallback = findBarFallback(quick.attached(), prompt);
        if (barFallback === null) return null;
        return {
          key: `clipboard-intent/error/${intent.fingerprint}`,
          icon: 'maka',
          title: tr('Explain copied error'),
          detail: intent.summary,
          trailing: tr('Clipboard'),
          action: barFallback.fallback.title,
          actions: async () => [dismissAction],
          run: () => {
            props.dismissClipboard?.([intent.fingerprint]);
            barFallback.fallback.run(prompt);
          },
        };
      }
    }
  });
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
        recommendedAt: undefined as number | undefined,
      })),
    ];
    return recommended(pool, usage, props.context?.()).map((row) => ({
      ...row,
      detail:
        row.recommendedAt !== undefined || row.unread
          ? row.detail
          : isFrequent(usage[row.key]!)
            ? tr('Frequently used')
            : undefined,
    }));
  };
  const sections = computed(() => {
    const groups: {
      key: string;
      title: string | null;
      rows: readonly Row[];
    }[] = home()
      ? [
          {
            key: 'recommended',
            title: tr('Recommended'),
            rows: composeHomeRecommendations({
              personalized: recommendations(),
              contextRow: clipboardRow(),
              tools: entries(),
              commandId: (row) => `${row.tool.instance.package.id}/${row.entry.id}`,
              usageLoaded: props.usage.loaded(),
            }),
          },
          { key: 'tools', title: tr('Tools'), rows: entries() },
        ]
      : [{ key: 'results', title: null, rows: results() }];
    let start = 0;
    return groups.flatMap((group): Section[] => {
      if (group.rows.length === 0) return [];
      const section = { ...group, start };
      start += group.rows.length;
      return [section];
    });
  });
  const listed = computed(() => sections().flatMap((section) => section.rows));
  const pinned = computed((): Row | null => {
    const found = fallbacks().find(({ fallback }) => fallback.placement === 'row');
    if (!found) return null;
    return {
      key: found.key,
      icon: found.handle.entries()[0]?.icon ?? 'app',
      title: found.fallback.title,
      pluginName: quickPluginName(found.tool),
      action: found.fallback.title,
      tool: quick.configurable(found.tool) ? found.tool : undefined,
      run: () => found.fallback.run(query().trim()),
    };
  });
  const rows = computed(() => [...listed(), ...(pinned() ? [pinned()!] : [])]);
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
    if (menuOpen() || confirm()) return;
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
    const first: QuickAction = {
      icon: row.icon === 'maka' ? 'command' : row.icon,
      title: row.action,
      run: () => executeRow(row),
    };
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
    choices.set([first, ...settings]);
    if (row.actions)
      void row.actions().then(
        (extra) => {
          if (ticket === menuRequest) choices.set([first, ...extra, ...settings]);
        },
        (reason) => failure.set(errorText(reason, 'Could not run {tool}.', { tool: row.title })),
      );
  };
  const selectAction = (action: QuickAction | undefined) => {
    if (!action) return;
    setMenu(false);
    if (action.confirm) confirm.set(action);
    else action.run();
  };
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
  const placeholder = () =>
    props.scope() !== null
      ? tr('Search {tool}', { tool: props.scope()!.entry.title })
      : tr('Search tools or ask Maka');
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
  return (
    <View style={frameStyle()}>
      <If
        when={props.page() === null}
        else={<QuickSettings quick={quick} tool={props.page()!} back={closeSettings} />}
      >
        <View style={quickBarStyle}>
          <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
            <MakaMark />
          </View>
          <If when={props.scope() !== null}>
            <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
              <Button
                focusable={false}
                surface="filled"
                fill={C.floatingRaised}
                accessibilityLabel={`${props.scope()!.entry.title} · ${tr('Back')}`}
                tooltip={textTooltip(() => `${tr('Back')} (${keymap.label('escape')})`)}
                onPress={() => {
                  props.leave();
                  refocus();
                }}
                style={{
                  height: 28,
                  paddingHorizontal: 8,
                  borderRadius: radius(PILL),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 4,
                  backgroundColor: C.floatingRaised,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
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
                          color={C.secondary}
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
                      { width: 14, height: 14, borderRadius: radius(4), flexShrink: 0 },
                      { objectFit: 'contain' },
                    ]}
                  />
                </If>
                <Text
                  style={{
                    fontSize: fontSizes.small,
                    lineHeight: 16,
                    fontWeight: fontWeights.medium,
                    color: C.text,
                  }}
                >
                  {props.scope()!.entry.title}
                </Text>
                <Icon name="close" size={12} color={C.muted} />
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
              if (!props.scope()) {
                const prefix = /^\s*(\S+)\s([\s\S]*)$/u.exec(value);
                if (prefix) {
                  const word = prefix[1]!.toLowerCase();
                  const searchable = entries().filter(({ entry }) => !entry.run);
                  const row =
                    searchable.find((row) => row.alias === word) ??
                    searchable.find(
                      (row) => entryMatch(word, undefined, row.entry.keywords) !== null,
                    );
                  if (row) {
                    const rest = prefix[2]!;
                    if (rest === query()) {
                      // Reusing the native field leaves `value` on screen if `query` stays equal.
                      syncedValue.set(value);
                      syncedValue.set(null);
                    }
                    props.enter(row.item, rest);
                    return;
                  }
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
                accessibilityLabel={voiceLabel()}
                tooltip={textTooltip(() =>
                  voice.phase() === 'recording' ? tr('Finish and transcribe') : voiceLabel(),
                )}
                selected={voice.phase() !== 'idle'}
                onPress={useVoice}
                style={{
                  height: 28,
                  minWidth: 28,
                  paddingHorizontal: voice.phase() !== 'idle' ? 8 : 0,
                  borderRadius: radius(PILL),
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'center',
                  gap: 4,
                }}
                selectedStyle={selectedRowStyle()}
              >
                <Icon
                  name="mic"
                  size={16}
                  filled={voice.phase() === 'recording'}
                  color={voice.phase() === 'recording' ? C.danger : C.muted}
                />
                <If when={voice.phase() !== 'idle'}>
                  <Text
                    style={{
                      color: C.text,
                      fontSize: fontSizes.small,
                      lineHeight: 16,
                      fontWeight: fontWeights.medium,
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
                    accessibilityLabel={item().fallback.title}
                    onPress={() => runFallback(item())}
                    style={{
                      height: 28,
                      paddingHorizontal: 8,
                      borderRadius: radius(PILL),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                    }}
                  >
                    <Text
                      style={{
                        color: C.secondary,
                        fontSize: fontSizes.small,
                        lineHeight: 16,
                        fontWeight: fontWeights.medium,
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
        <View
          style={{
            // A content-sized launcher must also fit the overlay above its footer.
            minHeight: menuOpen()
              ? Math.min(
                  MAX_LIST_HEIGHT,
                  Math.max(1, visibleActions().length) * menuRowStyle().minHeight +
                    64 +
                    visibleActions().filter(({ action }) => action.startsGroup).length * 9,
                )
              : 0,
            borderTopWidth: lineWidth(),
            borderTopColor: C.lineSoft,
            flexDirection: previewer() ? 'row' : 'column',
          }}
        >
          <View style={{ width: previewer() ? 264 : '100%' }}>
            <Scroll
              ref={(node) => {
                list = node;
              }}
              onScroll={({ offset }) => {
                scrolled = offset.y;
              }}
              style={{ height: previewer() ? MAX_LIST_HEIGHT : listHeight() }}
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
                          select={previewer() ? () => select(section().start + index()) : undefined}
                          pressed={refocus}
                          activate={executeRow}
                        />
                      )}
                    </Each>
                  </>
                )}
              </Each>
            </Scroll>
            <If when={pinned() !== null}>
              <View
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                  borderTopWidth: sections().length ? lineWidth() : 0,
                  borderTopColor: C.lineSoft,
                }}
              >
                <LauncherRow
                  row={pinned()!}
                  shortcut={menuOpen() ? undefined : shortcut(listed().length)}
                  selected={selected() === listed().length}
                  pressed={refocus}
                  activate={executeRow}
                />
              </View>
            </If>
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
        <If
          when={rows().length > 0}
          else={
            <Text
              style={{
                ...secondaryTextStyle,
                paddingHorizontal: 16,
                paddingVertical: 24,
                color: C.muted,
              }}
            >
              {quick
                .handles()
                .get(props.scope()?.tool.key ?? '')
                ?.emptyMessage?.() || tr('No matches.')}
            </Text>
          }
        >
          <If when={confirm() !== null}>
            <View
              style={{
                paddingHorizontal: 16,
                paddingVertical: 12,
                gap: 12,
                backgroundColor: C.chrome,
                borderTopWidth: lineWidth(),
                borderTopColor: C.lineSoft,
              }}
            >
              <Text style={{ ...bodyTextStyle, fontWeight: fontWeights.medium, color: C.text }}>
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
                    action?.run();
                  }}
                />
              </View>
            </View>
          </If>
          <QuickFooter
            menuOpen={menuOpen()}
            title={rows()[selected()]?.title ?? ''}
            onAction={activate}
            action={rows()[selected()]?.action ?? ''}
            menu={
              <Menu
                open={menuOpen()}
                onOpenChange={({ open }) => {
                  if (!actionComposing()) setMenu(open);
                }}
                popupStyle={{ ...floatingStyle(), width: 224 }}
                offset={-32}
                margin={0}
                placement="top"
                align="end"
                trigger={
                  <Button
                    accessibilityLabel={tr('Launcher actions')}
                    selected={menuOpen()}
                    style={{
                      height: 28,
                      paddingHorizontal: 8,
                      borderRadius: radius(PILL),
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 4,
                    }}
                    selectedStyle={selectedRowStyle()}
                  >
                    <Text
                      style={{
                        color: C.secondary,
                        fontSize: fontSizes.small,
                        lineHeight: 16,
                        fontWeight: fontWeights.medium,
                      }}
                    >
                      {tr('Launcher actions')}
                    </Text>
                    <QuickKeycap label={keymap.label('mod+k')} />
                  </Button>
                }
              >
                <Text style={{ ...menuLabelStyle(), numberOfLines: 1, textOverflow: 'ellipsis' }}>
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
                      ...inputTextStyle,
                      height: 32,
                      paddingLeft: 32 - lineWidth(),
                      paddingRight: 8,
                      color: C.text,
                      placeholderColor: C.muted,
                      backgroundColor: C.background,
                      borderWidth: lineWidth(),
                      borderColor: C.line,
                      borderRadius: inputBorderRadius(),
                    }}
                    focusStyle={{ borderColor: C.accent }}
                  />
                  <View style={{ position: 'absolute', left: 8, pointerEvents: 'none' }}>
                    <Icon name="search" size={16} color={C.muted} />
                  </View>
                </View>
                <If when={!visibleActions().length}>
                  <Text style={menuLabelStyle()}>{tr('No matches.')}</Text>
                </If>
                <Each of={visibleActions()} key={(item) => item.slot}>
                  {(item, index) => {
                    const destructive = () => Boolean(item().action.confirm);
                    const active = () => activeAction() === index();
                    return (
                      <>
                        <If when={item().action.startsGroup}>
                          <MenuSeparator style={menuSeparatorStyle()} />
                        </If>
                        <MenuItem
                          ref={(node) =>
                            effect(() => {
                              if (activeAction() === index()) node.reveal({ vertical: 'nearest' });
                            })
                          }
                          accessibilityLabel={item().action.title}
                          style={{
                            ...menuRowStyle(),
                            paddingVertical: 2,
                            minWidth: 184,
                            ...(active() ? menuRowHoverStyle() : {}),
                          }}
                          hoverStyle={menuRowHoverStyle()}
                          focusStyle={menuRowHoverStyle()}
                          onSelect={() => selectAction(item().action)}
                        >
                          <Icon
                            name={item().action.icon ?? 'command'}
                            size={16}
                            filled={active()}
                            color={destructive() ? C.danger : active() ? C.text : C.secondary}
                          />
                          <Text
                            style={{
                              ...menuDetailTextStyle,
                              color: destructive() ? C.danger : C.text,
                              flex: 1,
                              minWidth: 0,
                            }}
                          >
                            {item().action.title}
                            {item().action.confirm ? '…' : ''}
                          </Text>
                          <If when={active() || shortcut(item().slot) !== undefined}>
                            <QuickKeycap label={shortcut(item().slot) ?? '↵'} />
                          </If>
                        </MenuItem>
                      </>
                    );
                  }}
                </Each>
              </Menu>
            }
          />
        </If>
      </If>
    </View>
  );
}

/** A popup from the app's one engine; it never activates Maka over the app in use. */
function QuickEditor(props: { editor: QuickTextEditor; back(): void }) {
  cleanup(keymap.bind('escape', props.back, { when: 'always' }));
  return (
    <View style={[frameStyle(), { height: 380 }]}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          height: 52,
          paddingLeft: 12,
          paddingRight: 16,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
      >
        <Button
          accessibilityLabel={tr('Back')}
          tooltip={textTooltip(() => tr('Back'))}
          onPress={props.back}
          style={{
            width: 28,
            height: 28,
            borderRadius: radius(PILL),
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="back" color={C.muted} size={16} />
        </Button>
        <Text
          style={[
            {
              ...titleTextStyle,
              flex: 1,
              minWidth: 0,
              color: C.text,
            },
            { numberOfLines: 1, textOverflow: 'ellipsis' },
          ]}
        >
          {props.editor.title}
        </Text>
      </View>
      <View style={{ flex: 1, minHeight: 0, padding: 16, gap: 12 }}>
        <SettingsEditor
          autoFocus
          label={tr('Content')}
          value={props.editor.value()}
          change={(value) => props.editor.change(value)}
        />
        <If when={Boolean(props.editor.error())}>
          <InlineCallout tone="danger" message={props.editor.error() ?? ''} />
        </If>
      </View>
    </View>
  );
}

function QuickToolPanel(props: {
  runtime: QuickTools['runtime'];
  tool: UiContributionRef;
  viewId: string;
  params?: unknown;
  back(): void;
  enter(entryId: string, query?: string): void;
  openSession(sessionId: string, options?: QuickOpenSessionOptions): Promise<boolean>;
}) {
  // Fallback Escape binding: plugin panels mounted underneath win in LIFO order.
  cleanup(keymap.bind('escape', props.back, { when: 'always' }));
  return (
    <View style={[frameStyle(), { maxHeight: MAX_HEIGHT }]}>
      {props.runtime.renderView(
        quickPanelTarget(props.tool.instance.path, props.viewId),
        quickPanelView,
        {
          params: props.params,
          back: props.back,
          enter: props.enter,
          openSession: props.openSession,
        },
      )}
    </View>
  );
}

function QuickPopupSurface(props: { visible(): boolean; children: JSX.Element }) {
  // A window that does not activate leaves the keyboard with the app in use until focused.
  const popup = desktopAvailable ? currentWindow() : null;
  if (popup) {
    effect(() => {
      if (props.visible()) popup.focus();
    });
  }
  return <View style={{ width: '100%' }}>{props.children}</View>;
}

export function QuickLauncher(
  props: Navigation & {
    openSystemPermissions(): void;
    openMainSession(id: string): Promise<boolean>;
    currentSession(): string | null;
    opened: Signal<boolean>;
    conversing(): boolean;
    conversation(): JSX.Element;
    /** Closes the popup once a conversation in it has saved its draft. */
    close(): Promise<boolean>;
    closed(): void;
    quick: QuickTools;
  },
) {
  const { quick } = props;
  const { commands, handles } = quick;
  const failure = signal<ReturnType<typeof errorText> | null>(null);
  const usage = createUsageStore();
  const launcherOverlay = signal(false);
  const frontmostApp = signal<string | null>(null);
  const openAt = signal(Date.now());
  const rawClipboardIntent = signal<ClipboardIntent | null>(null);
  const dismissedClipboard = signal<readonly string[]>([]);
  const clipboardIntent = computed(() => {
    const intent = rawClipboardIntent();
    return intent && !dismissedClipboard().includes(intent.fingerprint) ? intent : null;
  });
  const dismissClipboard = (fingerprints: readonly string[]) => {
    const merged = [...new Set([...dismissedClipboard(), ...fingerprints])];
    dismissedClipboard.set(merged.slice(-32));
  };
  const contextSession = createQuickContextSession({
    host,
    setApp: (app) => frontmostApp.set(app),
    setIntent: (intent) => rawClipboardIntent.set(intent),
    setOpenAt: (at) => openAt.set(at),
    isEnabled: () => untracked(quick.enabled),
    isOpened: () => untracked(props.opened),
    batch,
  });
  cleanup(contextSession.reset);
  let creating = false;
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
  const listenOnOpen = signal<VoiceRequest>(null);
  const selection = signal<RowSelection>(null);

  // Tools live as long as the app, not the popup, so their commands run from shortcuts too.
  const tools = computed(() => quick.tools().filter(quick.toolEnabled));
  const hasActiveTool = (target: UiContributionRef) =>
    tools().some((item) => item.key === target.key);
  const hasPanelContribution = (target: UiContributionRef, id: string) =>
    hasQuickPanelContribution(
      quick.runtime.contributions(),
      target.instance.path,
      id,
      quickPanelView.id,
    );
  const tool = signal<ToolScope | null>(null);
  const scope = () => tool()?.entry ?? null;
  type Panel =
    | { editor: QuickTextEditor }
    | { tool: UiContributionRef; viewId: string; params?: unknown };
  const panel = signal<Panel | null>(null);
  const back = () => panel.set(null);
  // Drop open tool panels or settings pages if their tool is disabled or reloaded away.
  effect(() => {
    clearUnavailableQuickToolSurfaces({
      enabled: quick.enabled,
      hasActiveTool,
      hasPanel: hasPanelContribution,
      hasSettings: (target) => quick.configurable(target),
      panel: () => {
        const current = panel();
        return current !== null && 'tool' in current ? current : null;
      },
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
    const entry = quick.entries().find((row) => row.tool.key === target.key && row.entry.id === id);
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
  ) => {
    void openQuickToolPanel(
      target,
      viewId,
      {
        ...surfaceHost,
        canOpen: (current, id) =>
          quick.enabled() && hasActiveTool(current) && hasPanelContribution(current, id),
        setPanel: (next) => panel.set(next),
      },
      options,
    );
  };
  const openToolSession = async (
    target: UiContributionRef,
    sessionId: string,
    options?: QuickOpenSessionOptions,
  ): Promise<boolean> => {
    const id = sessionId.trim();
    if (creating || !id || !quick.enabled() || !hasActiveTool(target)) return false;
    creating = true;
    try {
      if (options?.target === 'main') {
        return await props.openMainSession(id);
      }
      if (!props.opened() || props.conversing()) return false;
      if (!(await props.vacate(id))) return false;
      if (!props.opened() || props.conversing() || !quick.enabled() || !hasActiveTool(target))
        return false;
      let message = options?.initialMessage;
      if (message && options?.preserveDraft) {
        const session = host.session(id);
        const draft = await loadDraft(session);
        if (!props.opened() || props.conversing() || !quick.enabled() || !hasActiveTool(target))
          return false;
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
          if (!props.opened() || props.conversing() || !quick.enabled() || !hasActiveTool(target))
            return false;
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
      creating = false;
    }
  };
  function renderPanel(current: Panel) {
    if ('editor' in current) return <QuickEditor editor={current.editor} back={back} />;
    return (
      <QuickToolPanel
        runtime={quick.runtime}
        tool={current.tool}
        viewId={current.viewId}
        params={current.params}
        back={back}
        enter={(id, text) =>
          batch(() => {
            back();
            enterToolEntry(current.tool, id, text);
          })
        }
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
    return quick.runtime.renderView({ path: tool.instance.path, id: tool.id }, quickToolView, {
      query: () => {
        const entered = scope();
        if (!entered) return query();
        return entered.tool.key === tool.key ? `${entered.entry.keywords[0]} ${query()}` : '';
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
      currentSession: props.currentSession,
      visible: props.opened,
      activeEntry: () => {
        const entered = scope();
        return entered?.tool.key === tool.key ? entered.entry.id : null;
      },
      openSystemPermissions: props.openSystemPermissions,
      editText: (editor) => panel.set({ editor }),
      enter: (id, text) => enterToolEntry(tool, id, text),
      close: () => {
        void props.close();
      },
      report: (reason) =>
        failure.set(errorText(reason, 'Could not run {tool}.', { tool: quick.title(tool) })),
      attach: (handle) => handles.set(new Map(handles()).set(tool.key, handle)),
    });
  };
  const show = (entered: ToolEntry | null, listen: VoiceRequest = null) =>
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
  const toggle = () => {
    if (props.opened()) void props.close();
    else if (contextSession.isPendingOpen()) contextSession.reset();
    else void contextSession.openBeforeFocus(() => show(null, 'automatic'));
  };
  effect(() => {
    contextSession.sync(props.opened(), quick.enabled());
  });
  /** A command's shortcut: runs it, or opens the launcher inside its tool. */
  const launch = (key: string) => {
    const found = untracked(quick.entries).find((item) => item.key === key);
    if (!found) return;
    const capture = untracked(props.opened)
      ? Promise.resolve(untracked(frontmostApp))
      : contextSession.captureFrontmost();
    void capture.then((app) => {
      if (!untracked(quick.enabled)) return;
      const latest = untracked(quick.entries).find((item) => item.key === key);
      if (!latest) return;
      usage.record(key, { app });
      if (latest.entry.run) {
        latest.entry.run();
      } else if (untracked(props.opened)) {
        show(latest);
      } else {
        void contextSession.openBeforeFocus(() => show(latest), app);
      }
    });
  };
  const register = (shortcut: string, onPress: () => void) => {
    let active = true;
    cleanup(() => {
      active = false;
      GlobalShortcut.unregister(shortcut);
    });
    void (async () => {
      try {
        const registered = await GlobalShortcut.register(shortcut, onPress);
        if (active) commands.registered(shortcut, registered ? null : 'Taken by another app');
      } catch (reason) {
        console.warn('Quick tools shortcut registration failed:', reason);
        if (active) commands.registered(shortcut, 'Could not register shortcut');
      }
    })();
  };
  // Only a change of the shortcuts themselves registers them again.
  const bound = computed(() =>
    (quick.enabled() ? quick.entries() : [])
      .flatMap(({ key }) => {
        const shortcut = commands.choice(key)?.shortcut;
        return shortcut ? [`${shortcut}\t${key}`] : [];
      })
      .join('\n'),
  );
  effect(() => {
    const list = bound()
      .split('\n')
      .filter(Boolean)
      .map((line) => line.split('\t') as [string, string]);
    for (const [shortcut, key] of list) register(shortcut, () => launch(key));
  });
  // The whole launcher is off until the user turns it on: no shortcut, no popup.
  effect(() => {
    if (!quick.enabled()) {
      if (untracked(props.opened)) void props.close();
      return;
    }
    register(commands.launcher(), toggle);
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
        defaultPosition="center"
        defaultSize={{ width: 680, height: 400 }}
        sizeToContent="height"
        // Escape stops a running reply, and every way out has to save the draft first. In a tool's
        // settings Escape goes back, and a picker the page opens must not close it.
        closeOnEscape={
          !launcherOverlay() &&
          !props.conversing() &&
          page() === null &&
          scope() === null &&
          panel() === null
        }
        // Like Raycast and QuickEditor, quickPanelView dismisses on blur; QuickSettings stays open.
        closeOnBlur={!props.conversing() && page() === null}
        onFocusChange={({ focused }) => {
          panelBlurred.set(!focused);
          // Keep the conversation mounted until its pending draft has been saved.
          if (!focused && props.opened() && props.conversing()) void props.close();
        }}
        closeOnPress={!props.conversing()}
        onClosePress={() => void props.close()}
        open={props.opened() && quick.enabled()}
        onOpenChange={({ open }) => {
          if (open) return;
          listenOnOpen.set(null);
          panelBlurred.set(true);
          back();
          page.set(null);
          tool.set(null);
          props.closed();
        }}
      >
        <QuickPopupSurface visible={() => props.opened() && quick.enabled()}>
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
                    selection={selection}
                    enter={enter}
                    leave={leave}
                    context={() => ({ app: frontmostApp(), now: openAt() })}
                    clipboardIntent={clipboardIntent}
                    dismissClipboard={dismissClipboard}
                    close={() => void props.close()}
                  />
                }
              >
                {renderPanel(panel()!)}
              </If>
            }
          >
            <View style={[frameStyle(), { maxHeight: MAX_HEIGHT }]}>{props.conversation()}</View>
          </If>
          <If when={props.opened() && quick.enabled()}>
            <Toaster top={12} right={12} maxWidth={340} />
          </If>
        </QuickPopupSurface>
      </Window>
    </>
  );
}
