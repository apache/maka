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
  keymap,
  platform,
  signal,
  Storage,
  Text,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import type { UiContributionRef } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { QuickEntry } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { tr } from './locale';
import { realtime } from './bakaRealtime';
import {
  choose,
  claimShortcutRecording,
  findShortcutConflict,
  migrateChoices,
  normalAlias,
  parseChoices,
  recordable,
  resolveShortcut,
  sameShortcut,
  type CommandChoice,
  type CommandChoices,
  type RealtimeShortcutField,
} from './quick-commands';
import { SettingsButton, SettingsInlineInput, SettingsRow, SettingsSection } from './SettingsPage';
import { SettingsAnchor } from './SettingsAnchor';
import {
  notifyQuickToolsLocalChange,
  subscribeQuickToolsExternalApply,
} from './quickToolsSettingsBus';
import { createSettingsList } from './settingsList';
import type { InputRef } from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  PILL,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';

export function realtimeFieldTitle(field: RealtimeShortcutField) {
  if (field === 'typing') return tr('Quick typing');
  if (field === 'hold') return tr('Hold to talk');
  return tr('Toggle live call');
}

export function realtimeConflict(shortcut: string, exclude?: RealtimeShortcutField) {
  const conflict = findShortcutConflict(shortcut, {
    apple,
    realtime: realtime.preferences(),
    excludeRealtime: exclude,
    excludeLauncher: true,
  });
  return conflict?.kind === 'realtime'
    ? tr('Used by {title}', { title: realtimeFieldTitle(conflict.field) })
    : null;
}

const KEY = 'maka.quick-launcher.commands';
const LAUNCHER_KEY = 'maka.quick-launcher.shortcut';
/** What opens the launcher until the user records another. */
const DEFAULT_LAUNCHER_SHORTCUT = 'alt+space';
const apple = platform.os === 'macos' || platform.os === 'ios';

/** An entry a quick tool offers, with the key its choices are kept under across runs. */
export type ToolEntry = { key: string; tool: UiContributionRef; entry: QuickEntry };

export const toolStoragePath = (tool: UiContributionRef) =>
  `${tool.instance.path.join('/')}/${tool.id}`;

export const entryKey = (tool: UiContributionRef, entry: QuickEntry) =>
  `${toolStoragePath(tool)}/${entry.id}`;

type ShortcutProblem = 'Taken by another app' | 'Could not register shortcut';

export type Commands = {
  /** Why the choices could not be read or saved. */
  failure(): unknown;
  reserved(field: keyof CommandChoice, value: string): boolean;
  disabled(key: string): boolean;
  boundShortcuts(): readonly { key: string; shortcut: string }[];
  choice(key: string): CommandChoice | undefined;
  choose(key: string, patch: Partial<Record<keyof CommandChoice, string | null>>): void;
  /** The shortcut that opens the launcher, which no command may take. */
  launcher(): string;
  setLauncher(shortcut: string): void;
  shortcutProblem(shortcut: string | undefined): string | undefined;
  registered(shortcut: string, problem: ShortcutProblem | null): void;
};

export function createCommands(disabledCommand: (key: string) => boolean): Commands {
  const failure = signal<unknown>(null);
  const report = (reason: unknown) => failure.set(reason);
  const choices = signal<CommandChoices>({});
  const shortcutProblems = signal<ReadonlyMap<string, ShortcutProblem>>(new Map());
  const launcher = signal(DEFAULT_LAUNCHER_SHORTCUT);
  const readFailure = signal<unknown>(null);
  const damaged = new Map<string, unknown>();
  let loaded = false;
  let loading: Promise<void> | undefined;
  let launcherChosen = false;
  let saving: Promise<void> = Promise.resolve();
  const serialize = (value: CommandChoices) =>
    JSON.stringify(damaged.size ? { ...Object.fromEntries(damaged), ...value } : value);
  const load = () => {
    loading = Storage.getItem(KEY)
      .then((stored) => {
        if (loaded) return;
        const parsed = parseChoices(stored, damaged);
        // A legacy key could otherwise migrate over an unreadable destination.
        const { value, migrated } = damaged.size
          ? { value: parsed, migrated: false }
          : migrateChoices(parsed);
        loaded = true;
        readFailure.set(damaged.size ? new Error('The quick tool shortcuts are damaged.') : null);
        choices.set(value);
        if (migrated) {
          const serialized = serialize(value);
          saving = saving.then(() => Storage.setItem(KEY, serialized)).catch(report);
        }
      })
      .catch((reason) => {
        if (!loaded) readFailure.set(reason);
      })
      .finally(() => {
        loading = undefined;
      });
    return loading;
  };
  void load();
  Storage.getItem(LAUNCHER_KEY)
    .then((stored) => {
      if (launcherChosen || stored === null) return;
      if (!recordable(apple).includes(stored))
        throw new Error('The quick launcher shortcut is damaged.');
      launcher.set(stored);
    })
    .catch(report);
  const stopExternal = subscribeQuickToolsExternalApply((next, changed) => {
    launcherChosen = true;
    launcher.set(next.launcherShortcut);
    if (changed && ![...changed].some((field) => field.startsWith('commands.'))) return;
    loaded = true;
    damaged.clear();
    readFailure.set(null);
    const normalized: Record<string, CommandChoice> = {};
    for (const [key, value] of Object.entries(next.commands ?? {})) {
      if (!value) continue;
      const entry: { shortcut?: string; alias?: string } = {};
      if (typeof value.shortcut === 'string' && value.shortcut) entry.shortcut = value.shortcut;
      if (typeof value.alias === 'string' && value.alias) entry.alias = value.alias;
      if (entry.shortcut || entry.alias) normalized[key] = entry;
    }
    choices.set(normalized);
  });
  cleanup(stopExternal);
  return {
    failure: () => failure() ?? readFailure(),
    reserved: (field, value) =>
      Object.entries(choices()).some(
        ([key, choice]) =>
          (field === 'shortcut'
            ? sameShortcut(choice.shortcut, value, apple)
            : choice[field] === value) && disabledCommand(key),
      ),
    disabled: disabledCommand,
    boundShortcuts: () =>
      Object.entries(choices())
        .flatMap(([key, choice]) =>
          typeof choice.shortcut === 'string' && !disabledCommand(key)
            ? [{ key, shortcut: choice.shortcut }]
            : [],
        )
        .sort((a, b) => a.key.localeCompare(b.key)),
    choice: (key) => choices()[key],
    choose: function edit(key, patch) {
      // Apply early edits on top of the saved choices, never a failed read.
      if (!loaded) {
        void (loading ?? load()).then(() => {
          if (loaded) edit(key, patch);
        });
        return;
      }
      if (damaged.delete(key) && !damaged.size) readFailure.set(null);
      const next = choose(choices(), key, patch);
      choices.set(next);
      const value = serialize(next);
      saving = saving
        .then(async () => {
          await Storage.setItem(KEY, value);
          notifyQuickToolsLocalChange('commands');
        })
        .catch(report);
    },
    launcher,
    setLauncher(shortcut) {
      launcherChosen = true;
      launcher.set(shortcut);
      saving = saving
        .then(async () => {
          await Storage.setItem(LAUNCHER_KEY, shortcut);
          notifyQuickToolsLocalChange('launcherShortcut');
        })
        .catch(report);
    },
    shortcutProblem(shortcut) {
      if (!shortcut) return undefined;
      const problem = shortcutProblems().get(shortcut);
      return problem === undefined ? undefined : tr(problem);
    },
    registered(shortcut, problem) {
      const current = shortcutProblems();
      if ((current.get(shortcut) ?? null) === problem) return;
      const next = new Map(current);
      if (problem === null) next.delete(shortcut);
      else next.set(shortcut, problem);
      shortcutProblems.set(next);
    },
  };
}

/** Records the next shortcut pressed while `recording` is this entry; Escape cancels. */
export function ShortcutRecorder(props: {
  shortcut: string | undefined;
  recording: boolean;
  start(): void;
  record(shortcut: string): void;
  /** Offers to remove the shortcut; without it one is always kept. */
  clear?: () => void;
  /** Offers to restore the default shortcut when the current binding differs. */
  reset?: () => void;
}) {
  effect(() => {
    if (!props.recording) return;
    // Native global shortcuts (macOS Carbon / Windows WM_HOTKEY) fire before window keymaps.
    cleanup(claimShortcutRecording((shortcut) => props.record(resolveShortcut(shortcut, apple))));
    cleanup(
      keymap.bind(
        Object.fromEntries(
          recordable(apple).map((keystroke) => [keystroke, () => props.record(keystroke)]),
        ),
        { when: 'always' },
      ),
    );
  });
  const theme = () => useResolvedTheme();
  const labelColor = () => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const raw = props.recording || props.shortcut === undefined ? t.colors.muted : t.colors.text;
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.states.hover, bg),
        resolveOpaqueLayer(t.states.press, bg),
        resolveOpaqueLayer(resolveSelectedRowStyle(t, 'group').backgroundColor, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('Record shortcut')}
        selected={props.recording}
        onPress={props.start}
        style={{
          minWidth: 120,
          height: 28,
          minHeight: 28,
          paddingHorizontal: 12,
          paddingVertical: 0,
          borderRadius: resolveThemeNominalRadius(theme(), PILL),
          borderWidth: theme().geometry.lineWidth,
          borderColor: props.recording ? theme().colors.accent : theme().colors.line,
          alignItems: 'center',
          justifyContent: 'center',
          ...(props.recording ? resolveSelectedRowStyle(theme(), 'group') : {}),
        }}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: 18,
            fontWeight:
              props.recording || props.shortcut === undefined
                ? FONT_WEIGHTS.regular
                : FONT_WEIGHTS.medium,
            color: labelColor(),
          }}
        >
          {props.recording
            ? tr('Press keys…')
            : props.shortcut === undefined
              ? tr('Record shortcut')
              : keymap.label(props.shortcut)}
        </Text>
      </Button>
      <If when={props.reset !== undefined && !props.recording}>
        <SettingsButton
          icon="undo"
          iconOnly
          tone="quiet"
          label={tr('Reset to default')}
          onPress={() => props.reset?.()}
        />
      </If>
      <If when={props.clear !== undefined && props.shortcut !== undefined && !props.recording}>
        <SettingsButton
          icon="trash"
          iconOnly
          tone="quiet"
          label={tr('Remove shortcut')}
          onPress={() => props.clear?.()}
        />
      </If>
    </View>
  );
}

function CommandRow(props: {
  list: ReturnType<typeof createSettingsList>;
  item: ToolEntry;
  all: readonly ToolEntry[];
  commands: Commands;
  recording: Signal<string | null>;
}) {
  const theme = () => useResolvedTheme();
  const { item, commands } = props;
  let aliasInput: InputRef | undefined;
  const aliasFocused = signal(false);
  effect(() => {
    if (aliasFocused())
      return keymap.bind('escape', () => props.list.focus(item.key), { when: 'always' });
  });
  const alias = signal(commands.choice(item.key)?.alias ?? '');
  effect(() => {
    const current = commands.choice(item.key)?.alias ?? '';
    if (!aliasFocused() && alias() !== current) {
      alias.set(current);
    }
  });
  const problem = signal<string | null>(null);
  const holder = (taken: (choice: CommandChoice | undefined) => boolean) =>
    props.all.find((other) => other.key !== item.key && taken(commands.choice(other.key)));
  const changeAlias = (text: string) => {
    alias.set(text);
    const next = normalAlias(text);
    const other = next
      ? (holder((choice) => choice?.alias === next) ??
        props.all.find(
          (other) =>
            other.key !== item.key &&
            other.entry.keywords.some((keyword) => keyword.toLowerCase() === next),
        ))
      : undefined;
    if (other) return problem.set(tr('Used by {title}', { title: other.entry.title }));
    problem.set(null);
    if (next && commands.reserved('alias', next)) return problem.set(tr('Used by a disabled tool'));
    commands.choose(item.key, { alias: next || null });
  };
  const record = (shortcut: string) => {
    props.recording.set(null);
    const conflict = realtimeConflict(shortcut);
    if (conflict) return problem.set(conflict);
    const other = holder((choice) => sameShortcut(choice?.shortcut, shortcut, apple));
    if (sameShortcut(shortcut, commands.launcher(), apple))
      return problem.set(tr('Used by {title}', { title: tr('Quick launcher') }));
    if (other) return problem.set(tr('Used by {title}', { title: other.entry.title }));
    problem.set(null);
    if (commands.reserved('shortcut', shortcut)) return problem.set(tr('Used by a disabled tool'));
    commands.choose(item.key, { shortcut });
  };
  const shortcut = () => commands.choice(item.key)?.shortcut;
  const status = () => {
    const current = problem();
    if (current) return current;
    const key = shortcut();
    return key ? (realtimeConflict(key) ?? commands.shortcutProblem(key)) : undefined;
  };
  return (
    <SettingsAnchor id={item.key} onReveal={() => props.list.focus(item.key, true)}>
      <View
        focusable
        focusVisibleStyle={resolveFocusRingStyle(theme())}
        ref={(node) => props.list.row(item.key, node, () => aliasInput?.focus())}
        onFocus={() => props.list.onRowFocus(item.key)}
        style={{
          backgroundColor: props.list.active() === item.key ? theme().states.selected : undefined,
        }}
      >
        <SettingsRow
          label={item.entry.title}
          status={status()}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, width: 300 }}>
              <SettingsInlineInput
                ref={(node) => {
                  aliasInput = node;
                }}
                onFocus={() => {
                  aliasFocused.set(true);
                  props.list.select(item.key);
                }}
                onBlur={() => aliasFocused.set(false)}
                label={tr('Alias')}
                // The first keyword is the built-in alias, until the user gives their own.
                placeholder={item.entry.keywords[0]}
                value={alias()}
                change={changeAlias}
              />
              <ShortcutRecorder
                shortcut={shortcut()}
                recording={props.recording() === item.key}
                start={() => {
                  props.list.focus(item.key);
                  problem.set(null);
                  props.recording.set(item.key);
                }}
                record={record}
                clear={() => {
                  props.list.focus(item.key);
                  commands.choose(item.key, { shortcut: null });
                }}
              />
            </View>
          }
        />
      </View>
    </SettingsAnchor>
  );
}

/** A tool's entries, each with its alias and shortcut. */
export function CommandSettings(props: {
  entries: readonly ToolEntry[];
  all: readonly ToolEntry[];
  commands: Commands;
  recording: Signal<string | null>;
}): JSX.Element {
  const list = createSettingsList(
    () => props.entries.map((item) => item.key),
    () => !props.recording(),
  );
  return (
    <View ref={list.root} {...list.focusProps} focusable>
      <SettingsSection
        title={tr('Commands')}
        note={tr(
          'A shortcut runs the command from any app. Typing the alias finds it; left empty, the built-in alias is used.',
        )}
      >
        <Each of={props.entries} key={(item: ToolEntry) => item.key}>
          {(item) => (
            <CommandRow
              list={list}
              item={item()}
              all={props.all}
              commands={props.commands}
              recording={props.recording}
            />
          )}
        </Each>
      </SettingsSection>
    </View>
  );
}

/** The shortcut that opens the launcher, recorded like a command's and never another's. */
export function LauncherShortcutRow(props: {
  label?: string;
  description?: string;
  all: readonly ToolEntry[];
  commands: Commands;
  recording: Signal<string | null>;
}): JSX.Element {
  const { commands } = props;
  const problem = signal<string | null>(null);
  const record = (shortcut: string) => {
    props.recording.set(null);
    const conflict = realtimeConflict(shortcut);
    if (conflict) return problem.set(conflict);
    const other = props.all.find((item) =>
      sameShortcut(commands.choice(item.key)?.shortcut, shortcut, apple),
    );
    if (other) return problem.set(tr('Used by {title}', { title: other.entry.title }));
    problem.set(null);
    if (commands.reserved('shortcut', shortcut)) return problem.set(tr('Used by a disabled tool'));
    commands.setLauncher(shortcut);
  };
  return (
    <SettingsRow
      label={props.label ?? tr('Shortcut to open the quick launcher')}
      description={props.description}
      status={
        problem() ??
        realtimeConflict(commands.launcher()) ??
        commands.shortcutProblem(commands.launcher())
      }
      trailing={
        <ShortcutRecorder
          shortcut={commands.launcher()}
          recording={props.recording() === 'launcher'}
          start={() => {
            problem.set(null);
            props.recording.set('launcher');
          }}
          record={record}
        />
      }
    />
  );
}
