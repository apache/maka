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

import { cleanup, effect, inputAction, List, platform, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import type { Bounds, CaretEvent, InputRef, ListRef, ViewRef } from 'nsh';
import { keymap } from 'nsh';
import { windowSize } from 'nsh';
import { tr } from '../../../../products/maka/workbench/app/locale';
import { createText, errorText } from '../../../../products/maka/workbench/app/text';
import type {
  ComposerSession,
  ComposerSendAction as SendAction,
  ComposerCommand,
  ComposerViewInput,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';
import {
  routeKey,
  sameRoute,
  serviceTier,
  thinkingLevel,
} from '../../../../products/maka/workbench/app/modelSelection';
import { matchComposerCommand } from '../../../../products/maka/workbench/app/composerCommands';
import {
  completionToken,
  decodeFilePath,
  fileInvocation,
  isWindowsWorkspacePath,
  noteInvocation,
  parseFileCompletionQuery,
  referenceEdit,
  sessionInvocation,
  sessionMentionGroups,
  validSelection,
} from './composerCompletionSyntax.ts';
import type { CompletionToken, Selection } from './composerCompletionSyntax.ts';
import {
  AnimatedOverlay,
  Button,
  FONT_SIZES,
  floatingSurfaceStyle,
  resolveDisabledStyle,
  resolveMenuDetailTextStyle,
  resolveMenuLabelStyle,
  resolveMenuRowStyle,
  resolveMenuSeparatorStyle,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { createComposerPaste } from '../../../../products/maka/workbench/app/composerPaste';
import {
  inputEditor,
  type ComposerEditor,
} from '../../../../products/maka/workbench/app/ComposerEditor';
import { promptTemplates } from '../../../../products/maka/workbench/app/promptTemplates';
import {
  createPendingTemplateInsert,
  matchPendingTemplateInsert,
  matchPromptTemplates,
  matchSlashCommands,
  promptTemplateDetail,
  promptHistorySearch,
  resolveSlashCompletionItems,
  type PendingTemplateInsert,
  type PromptTemplate,
} from '../../../../products/maka/workbench/app/promptTemplatesCore';

type Source =
  | 'add'
  | 'references'
  | 'files'
  | 'skills'
  | 'commands'
  | 'prompts'
  | 'history'
  | 'slash';
type Pending = NonNullable<ReturnType<NonNullable<ComposerViewInput['pending']>>>;
type Owner = ComposerSession | Pending;
const isSession = (owner: Owner): owner is ComposerSession => 'sessionId' in owner;
const editable = (owner: Owner) => (isSession(owner) ? owner.editable() : !owner.sending());
const sessionId = (owner: Owner) => (isSession(owner) ? owner.sessionId : null);
const ownerId = (owner: Owner) => (isSession(owner) ? owner.sessionId : owner.id);
type Editor = { sessionId: string | null; node: ComposerEditor };
type HistorySearch = ReturnType<typeof promptHistorySearch>;
type AddState = {
  attachmentDisabled: boolean;
  filesDisabled: boolean;
  hasHistory: boolean;
};
type Read = {
  serial: number;
  owner: Owner;
  editor: ComposerEditor;
  text: string;
  selection: Selection;
  token: CompletionToken | null;
  source: Source;
  explicit: boolean;
  query: string;
  inputQuery: string;
  workspace: string | null;
  directory: WorkspacePath | null;
  context: string;
  commands: ComposerCommand[];
  templates: readonly PromptTemplate[];
  historySearch: HistorySearch | null;
  addState: AddState | null;
  canLookup: boolean;
};
type IconName = Parameters<typeof Icon>[0]['name'];
type Row = {
  id: string;
  title: string;
  detail?: string;
  /** The keys or trigger that reach this row directly, in the row's trailing lane. */
  shortcut?: string;
  /** The section the row belongs to, named above its first row. */
  heading?: string;
  /** A separator above the row, between unnamed groups. */
  divider?: boolean;
  icon: IconName;
  disabled?: boolean;
  action: { read: number; id: string };
} & (
  | { kind: 'source'; source: 'files' | 'skills' | 'commands' | 'prompts' | 'history' }
  | { kind: 'attachment' }
  | { kind: 'insert'; insert: string }
  | { kind: 'lazy-insert'; resolve(): Promise<string | null> }
  | { kind: 'template'; content: string }
  | { kind: 'directory'; path: string; directory: WorkspacePath }
  | { kind: 'command'; command: ComposerCommand }
);
type Options = {
  rootId?: string;
  session(): ComposerSession | null;
  pending(): Pending | null;
  commands(): ComposerCommand[];
  active(): boolean;
};
type FileRead = { close(): Promise<void>; closing: Promise<void> | null };

const sameSelection = (a: Selection, b: Selection) => a.start === b.start && a.end === b.end;
const usesModel = (source: Source) => source === 'skills' || source === 'slash';
const backendKey = (backend: ReturnType<Owner['backend']>) =>
  backend ? [routeKey(backend), thinkingLevel(backend), serviceTier(backend)] : null;
const contextKey = (owner: Owner, source: Source) => {
  const confirmation = isSession(owner) ? null : owner.confirmation();
  if (!usesModel(source)) return JSON.stringify([confirmation]);
  const backend = owner.backend();
  const details = owner.modelDetails();
  return JSON.stringify([
    confirmation,
    backendKey(backend),
    details.kind === 'ready' ? backendKey(details.choice.selection) : details.kind,
  ]);
};
const sameToken = (a: CompletionToken | null, b: CompletionToken | null) =>
  a === b ||
  (a !== null &&
    b !== null &&
    a.kind === b.kind &&
    a.start === b.start &&
    a.end === b.end &&
    a.query === b.query &&
    a.leading === b.leading);
const sameDirectory = (a: WorkspacePath | null, b: WorkspacePath | null) =>
  a === b || (a !== null && b !== null && a.bytesBase64 === b.bytesBase64);
const sameCommand = (a: ComposerCommand, b: ComposerCommand) =>
  a.id === b.id &&
  a.trigger === b.trigger &&
  a.title === b.title &&
  a.detail === b.detail &&
  a.hint === b.hint &&
  Boolean(a.takesArgument) === Boolean(b.takesArgument);
const sameCommands = (a: readonly ComposerCommand[], b: readonly ComposerCommand[]) =>
  a.length === b.length && a.every((command, index) => sameCommand(command, b[index]!));
const sameTemplate = (a: PromptTemplate, b: PromptTemplate) =>
  a.id === b.id && a.name === b.name && a.title === b.title && a.content === b.content;
const sameTemplates = (a: readonly PromptTemplate[], b: readonly PromptTemplate[]) =>
  a.length === b.length && a.every((template, index) => sameTemplate(template, b[index]!));
const sameAddState = (a: AddState | null, b: AddState | null) =>
  a === b ||
  (a !== null &&
    b !== null &&
    a.attachmentDisabled === b.attachmentDisabled &&
    a.filesDisabled === b.filesDisabled &&
    a.hasHistory === b.hasHistory);
const sameRead = (a: Read | null, b: Read) =>
  a !== null &&
  a.owner === b.owner &&
  a.editor === b.editor &&
  a.text === b.text &&
  sameSelection(a.selection, b.selection) &&
  sameToken(a.token, b.token) &&
  a.source === b.source &&
  a.explicit === b.explicit &&
  a.query === b.query &&
  a.inputQuery === b.inputQuery &&
  a.workspace === b.workspace &&
  sameDirectory(a.directory, b.directory) &&
  a.context === b.context &&
  a.canLookup === b.canLookup &&
  a.historySearch === b.historySearch &&
  sameAddState(a.addState, b.addState) &&
  sameCommands(a.commands, b.commands) &&
  sameTemplates(a.templates, b.templates);

/** One resident editor owns its menu, selection and latest outstanding lookup. */
export function createComposerCompletion(options: Options) {
  const owner = () => options.session() ?? options.pending();
  const editor = signal<Editor | null>(null);
  const caret = signal<Bounds | null>(null);
  const selection = signal<Selection>({ start: 0, end: 0 });
  const composing = () => !!editor()?.node.composing();
  const explicit = signal<
    Exclude<Source, 'history'> | { owner: ComposerSession; search: HistorySearch } | null
  >(null);
  const query = signal('');
  const queryInput = signal<ComposerEditor | null>(null);
  const querySelection = signal<Selection>({ start: 0, end: 0 });
  const queryComposing = signal(false);
  const queryFocused = signal(false);
  const opened = signal<Read | null>(null);
  const rows = signal<Row[]>([]);
  const selected = signal(0);
  const loading = signal(false);
  const error = createText();
  let list: ListRef | undefined;
  let addAnchor: ViewRef | undefined;
  let serial = 0;
  let current: Read | null = null;
  let dismissed: Pick<Read, 'owner' | 'editor' | 'text' | 'selection'> | null = null;
  let pendingInsert: PendingTemplateInsert<Owner, ComposerEditor> | null = null;
  let wanted: Read | null = null;
  let querying = false;
  let alive = true;
  let fileRead: FileRead | null = null;
  let directoryHint: { prefix: string; path: WorkspacePath } | null = null;
  let textVersion = 0;
  let clearGeneration = 0;
  const clearedDraft = signal<{ owner: ComposerSession; text: string; version: number } | null>(
    null,
  );
  const forgetClearedDraft = () => {
    clearGeneration++;
    clearedDraft.set(null);
  };
  effect(() => {
    const cleared = clearedDraft();
    if (!cleared) return;
    const draft = cleared.owner.draft();
    if (
      options.session() !== cleared.owner ||
      cleared.owner.run() !== null ||
      (draft !== '' && (draft !== cleared.text || cleared.version !== textVersion))
    )
      clearedDraft.set(null);
  });
  let pendingCommand: {
    owner: Owner;
    text: string;
    version: number;
    confirmation: string | null;
    id: string;
  } | null = null;

  const releaseFile = (read: FileRead) => (read.closing ??= read.close());
  const stopFile = () => {
    if (fileRead) void releaseFile(fileRead).catch(() => {});
  };
  const fileQuery = (typed: string, workspacePath: string) =>
    parseFileCompletionQuery(typed, directoryHint, isWindowsWorkspacePath(workspacePath));

  const owns = (read: Read) =>
    alive &&
    options.active() &&
    owner() === read.owner &&
    editable(read.owner) &&
    editor()?.sessionId === sessionId(read.owner) &&
    editor()?.node === read.editor &&
    read.owner.draft() === read.text &&
    sameSelection(selection(), read.selection) &&
    contextKey(read.owner, read.source) === read.context &&
    !composing();
  const sameDismissed = (context: Pick<Read, 'owner' | 'editor' | 'text' | 'selection'>) =>
    dismissed !== null &&
    dismissed.owner === context.owner &&
    dismissed.editor === context.editor &&
    dismissed.text === context.text &&
    sameSelection(dismissed.selection, context.selection);
  const matchPendingInsert = (context: Pick<Read, 'owner' | 'editor' | 'text' | 'selection'>) =>
    matchPendingTemplateInsert(pendingInsert, context);
  const hide = () => {
    stopFile();
    current = null;
    wanted = null;
    opened.set(null);
    rows.set([]);
    loading.set(false);
  };
  const close = () => {
    dismissed = current;
    explicit.set(null);
    hide();
  };
  const dismiss = () => {
    close();
    editor()?.node.focus();
  };
  const paste = createComposerPaste({
    owner: options.session,
    active: options.active,
    editor: (owner) => {
      const target = editor();
      return target?.sessionId === owner.sessionId ? target.node : null;
    },
    selection,
    composing,
    dismiss: close,
  });
  paste.bindClipboard();
  const row = <T extends Omit<Row, 'action'>>(read: Read, value: T): Row =>
    Object.assign(value, {
      action: { read: read.serial, id: value.id },
    }) as Row;
  const eligibleCommands = (read: Read) =>
    read.commands.filter(
      (command) =>
        read.explicit ||
        !read.token ||
        !read.text.slice(read.token.end).trim() ||
        command.takesArgument,
    );
  const commandRow = (read: Read, command: ComposerCommand): Row =>
    row(read, {
      id: `command:${command.id}`,
      kind: 'command',
      command,
      title: `/${command.trigger}`,
      detail: command.title,
      get heading() {
        return tr('Commands');
      },
      icon: commandIcons[command.trigger] ?? 'command',
    });
  const promptRow = (read: Read, template: PromptTemplate): Row =>
    row(read, {
      id: `prompt:${template.id}:${template.name}`,
      kind: 'template',
      content: template.content,
      title: `/${template.name}`,
      detail: promptTemplateDetail(template),
      get heading() {
        return tr('Prompts');
      },
      icon: 'snippet',
    });
  const commandRows = (read: Read) =>
    matchSlashCommands(eligibleCommands(read), read.query).map((command) =>
      commandRow(read, command),
    );
  const promptRows = (read: Read): Row[] =>
    matchPromptTemplates(read.templates, read.query).map((template) => promptRow(read, template));
  const openHistory = (session: ComposerSession) => {
    if (!alive || !options.active() || owner() !== session || !session.editable() || composing())
      return;
    const entries = session.promptHistory?.();
    if (!entries?.length) return;
    dismissed = null;
    query.set('');
    explicit.set({ owner: session, search: promptHistorySearch(entries) });
  };
  const localRows = (read: Read): Row[] => {
    if (read.source === 'add' && read.addState)
      return [
        row(read, {
          id: 'add:attachment',
          kind: 'attachment',
          get title() {
            return tr('Attach files…');
          },
          shortcut: keymap.label('mod+u'),
          icon: 'paperclip',
          disabled: read.addState.attachmentDisabled,
        }),
        row(read, {
          id: 'add:files',
          kind: 'source',
          source: 'files',
          get title() {
            return tr('Reference a workspace file');
          },
          shortcut: '@',
          icon: 'file',
          disabled: read.addState.filesDisabled,
        }),
        row(read, {
          id: 'add:skills',
          kind: 'source',
          source: 'skills',
          get title() {
            return tr('Use a skill');
          },
          shortcut: '$',
          divider: true,
          icon: 'book',
        }),
        row(read, {
          id: 'add:prompts',
          kind: 'source',
          source: 'prompts',
          get title() {
            return tr('Prompt templates');
          },
          shortcut: '/',
          icon: 'snippet',
        }),
        ...(read.addState.hasHistory
          ? [
              row(read, {
                id: 'add:history',
                kind: 'source',
                source: 'history',
                get title() {
                  return tr('Prompt history');
                },
                shortcut: platform.os === 'web' ? undefined : keymap.label('ctrl+r'),
                icon: 'search',
              }),
            ]
          : []),
        ...read.commands.map((command) =>
          row(read, {
            id: `command:${command.id}`,
            kind: 'command',
            command,
            title: command.title,
            shortcut: '/goal',
            icon: 'goal',
          }),
        ),
        row(read, {
          id: 'add:commands',
          kind: 'source',
          source: 'commands',
          get title() {
            return tr('Message commands');
          },
          shortcut: '/',
          icon: 'command',
        }),
      ];
    if (read.source === 'history') {
      if (!read.historySearch) return [];
      return read.historySearch(read.query).map(({ content, title, index }) =>
        row(read, {
          id: 'history:' + index,
          kind: 'template',
          content,
          title,
          icon: 'up',
        }),
      );
    }
    if (read.source === 'commands') return commandRows(read);
    if (read.source === 'prompts') return promptRows(read);
    if (read.source === 'slash') {
      return resolveSlashCompletionItems(
        eligibleCommands(read),
        read.templates,
        read.query,
        Boolean(read.token?.leading),
      ).map((item) =>
        item.kind === 'command' ? commandRow(read, item.command) : promptRow(read, item.template),
      );
    }
    return [];
  };
  const appendRows = (read: Read, matches: Row[], prepend = false) => {
    if (current !== read || !owns(read) || matches.length === 0) return;
    const previous = rows();
    rows.set(prepend ? [...matches, ...previous] : [...previous, ...matches]);
    if (prepend && selected() > 0) selected.set(selected() + matches.length);
    if (previous.length === 0 || (prepend && selected() === 0))
      list?.scrollToIndex({ index: 0, animated: false, viewPosition: 0 });
  };
  const lookupFiles = async (read: Read) => {
    const owner = read.owner;
    const files = owner.completion.files;
    if (!files) return;
    const stream = await files(read.query, read.directory);
    const active: FileRead = { close: () => stream.close(), closing: null };
    fileRead = active;
    const seen = new Set<string>();
    try {
      while (current === read && owns(read)) {
        const result = await stream.next();
        if (result === null || current !== read || !owns(read)) break;
        const matches = result.entries
          .filter((entry) => {
            const key = entry.path.bytesBase64;
            if (seen.has(key)) return false;
            seen.add(key);
            return true;
          })
          .map((entry) => {
            const path = decodeFilePath(entry.path);
            const insert = path === null ? null : fileInvocation(path);
            const title = path?.replace(/\p{Cc}/gu, '�') ?? owner.completion.pathLabel(entry.path);
            const common = {
              id: `file:${entry.path.bytesBase64}`,
              get heading() {
                return tr('Files');
              },
              title: title + (entry.kind === 'directory' ? '/' : ''),
              get detail() {
                return insert === null
                  ? tr('This file name cannot be inserted as text.')
                  : undefined;
              },
              disabled: insert === null,
            };
            return entry.kind === 'directory'
              ? row(read, {
                  ...common,
                  kind: 'directory',
                  path: path ?? '',
                  directory: entry.path,
                  icon: 'folder',
                })
              : row(read, {
                  ...common,
                  kind: 'insert',
                  insert: insert ?? '',
                  icon: 'file',
                });
          });
        appendRows(read, matches);
      }
    } finally {
      await releaseFile(active);
      if (fileRead === active) fileRead = null;
    }
  };
  const lookupSessions = async (read: Read) => {
    const activeId = sessionId(read.owner);
    const sessions = (await read.owner.completion.sessions(read.inputQuery)).filter(
      (session) => session.rootId !== undefined || session.id === '' || session.id !== activeId,
    );
    const groups = sessionMentionGroups(sessions);
    appendRows(
      read,
      groups.flatMap((group, groupIndex) =>
        group.map((session, index) => {
          if (session.isBaka) {
            const bakaId = session.id;
            const resolve = session.resolveSessionId;
            return row(read, {
              id: `baka:${session.rootId ?? 'local'}:${bakaId || 'pending'}`,
              ...(bakaId
                ? { kind: 'insert' as const, insert: sessionInvocation(session) }
                : {
                    kind: 'lazy-insert' as const,
                    resolve: async () => {
                      const resolvedId = await resolve?.();
                      return resolvedId ? sessionInvocation({ ...session, id: resolvedId }) : null;
                    },
                  }),
              title: session.title || tr('Baka'),
              detail: session.rootId ? undefined : session.rootName,
              get heading() {
                return session.rootId ? session.rootName : tr('Baka');
              },
              divider: index === 0 && groupIndex > 0,
              icon: 'baka',
            });
          }
          const room = session.kind === 'room';
          const duplicate = group.some(
            (other) => other !== session && other.title === session.title,
          );
          const folder = duplicate
            ? session.workspace.path.split(/[\\/]/).filter(Boolean).at(-1)
            : undefined;
          return row(read, {
            id: `session:${session.rootId ?? 'local'}:${session.id}`,
            kind: 'insert',
            insert: sessionInvocation(session),
            title: session.title,
            detail: folder,
            get heading() {
              return session.rootName ?? tr(room ? 'Rooms' : 'Conversations');
            },
            divider: index === 0 && groupIndex > 0,
            icon: room ? 'symbol' : 'conversation',
          });
        }),
      ),
      true,
    );
  };
  const lookupRoles = async (read: Read) => {
    const queryRoles = read.owner.completion.roles;
    if (!queryRoles) return;
    const roles = (await queryRoles(read.inputQuery))
      .filter((role) => !role.overridden && role.availability.kind === 'available')
      .slice(0, 8);
    if (roles.length === 0) return;
    appendRows(
      read,
      roles.map((role) =>
        row(read, {
          id: `role:${role.location}:${role.slug}`,
          kind: 'insert',
          insert: `[@${role.name.replace(/([\[\]\\])/g, '\\$1')}](maka://role/${role.slug}) `,
          title: role.name,
          detail: role.description || role.backendDisplay?.label || `@${role.slug}`,
          get heading() {
            return tr('Roles');
          },
          icon: 'bot',
        }),
      ),
      true,
    );
  };
  const lookupNotes = async (read: Read) => {
    const searchNotes = read.owner.completion.notes;
    if (!searchNotes) return;
    let notes: readonly { id: string; title: string; uri: string }[];
    try {
      notes = await searchNotes(read.inputQuery);
    } catch {
      return;
    }
    if (notes.length === 0) return;
    appendRows(
      read,
      notes.slice(0, 8).map((note) =>
        row(read, {
          id: `note:${note.id}`,
          kind: 'insert',
          insert: noteInvocation(note),
          title: note.title || note.id,
          detail: note.id !== note.title ? note.id : undefined,
          get heading() {
            return tr('Notes');
          },
          icon: 'note',
        }),
      ),
      true,
    );
  };
  const lookup = async (read: Read): Promise<void> => {
    if (read.source === 'files') return lookupFiles(read);
    if (read.source === 'references') {
      for (const result of await Promise.allSettled([
        lookupRoles(read),
        lookupNotes(read),
        lookupSessions(read),
        lookupFiles(read),
      ])) {
        if (result.status === 'rejected') throw result.reason;
      }
      return;
    }
    const owner = read.owner;
    const backend = owner.backend();
    const details = owner.modelDetails();
    if (!backend || details.kind !== 'ready' || !sameRoute(backend, details.choice.selection))
      return;
    const result = await owner.completion.skills({
      backend,
      query: read.query,
    });
    appendRows(
      read,
      result.skills.map((skill) =>
        row(read, {
          id: `skill:${skill.reference}`,
          kind: 'insert',
          insert: skill.invocation,
          title: skill.name,
          detail: skill.description,
          get heading() {
            return tr('Skills');
          },
          icon: 'book',
        }),
      ),
    );
  };
  const pump = async () => {
    if (querying) return;
    querying = true;
    try {
      while (alive && wanted) {
        const read = wanted;
        wanted = null;
        try {
          await lookup(read);
          if (current === read && owns(read)) loading.set(false);
        } catch (reason) {
          if (current === read && owns(read)) {
            error.set(errorText(reason, 'Could not load suggestions.'));
            loading.set(false);
          }
        }
      }
    } finally {
      querying = false;
    }
  };
  effect(() => {
    const currentOwner = owner();
    const binding = editor();
    if (!options.active()) {
      if (current) dismissed = current;
      pendingInsert = null;
      explicit.set(null);
      hide();
      return;
    }
    if (
      !currentOwner ||
      !editable(currentOwner) ||
      !binding ||
      binding.sessionId !== sessionId(currentOwner) ||
      composing()
    ) {
      const request = explicit();
      if (request && typeof request !== 'string') explicit.set(null);
      hide();
      return;
    }
    const text = currentOwner.draft();
    const range = selection();
    if (!validSelection(text, range)) {
      hide();
      return;
    }
    const context = { owner: currentOwner, editor: binding.node, text, selection: range };
    const request = explicit();
    if (request && typeof request !== 'string' && request.owner !== currentOwner) {
      close();
      return;
    }
    const requested = request && typeof request !== 'string' ? 'history' : request;
    if (requested !== null) {
      pendingInsert = null;
    } else {
      const insertState = matchPendingInsert(context);
      if (insertState === 'settled') {
        dismissed = { ...context, selection: { ...range } };
        pendingInsert = null;
        hide();
        return;
      }
      if (insertState === 'transit') {
        hide();
        return;
      }
      pendingInsert = null;
    }
    if (dismissed && !sameDismissed(context)) dismissed = null;
    if (sameDismissed(context)) {
      hide();
      return;
    }
    const token = completionToken(text, range);
    const source =
      requested ??
      (token?.kind === 'file'
        ? 'references'
        : token?.kind === 'skill'
          ? 'skills'
          : token
            ? 'slash'
            : null);
    if (source === null) {
      hide();
      return;
    }
    const commands =
      source === 'commands' || (source === 'slash' && token?.leading)
        ? options.commands()
        : source === 'add'
          ? options.commands().filter((command) => command.trigger === 'goal')
          : [];
    const templates =
      source === 'prompts' || source === 'slash'
        ? promptTemplates.composerTemplates(options.rootId)
        : [];
    const historySearch =
      source === 'history' && request && typeof request !== 'string' ? request.search : null;
    const addState =
      source === 'add'
        ? {
            attachmentDisabled: isSession(currentOwner)
              ? currentOwner.attachments.restoring()
              : currentOwner.completion.files === null,
            filesDisabled: currentOwner.completion.files === null,
            hasHistory: Boolean(isSession(currentOwner) && currentOwner.promptHistory?.().length),
          }
        : null;
    const inputQuery = requested === null ? (token?.query ?? '') : query();
    const workspace =
      source === 'files' || source === 'references' ? currentOwner.workspace() : null;
    const location =
      workspace !== null
        ? fileQuery(inputQuery, workspace)
        : { query: inputQuery, directory: null };
    let canLookup = false;
    if (source === 'references') canLookup = true;
    else if (source === 'files') canLookup = currentOwner.completion.files !== null;
    else if (usesModel(source)) {
      const model = currentOwner.modelDetails();
      canLookup =
        model.kind === 'ready' && sameRoute(currentOwner.backend(), model.choice.selection);
    }
    const read: Read = {
      serial: serial + 1,
      owner: currentOwner,
      editor: binding.node,
      text,
      selection: { ...range },
      token: requested === null ? token : null,
      source,
      explicit: requested !== null,
      ...location,
      inputQuery,
      workspace,
      context: contextKey(currentOwner, source),
      commands,
      templates,
      historySearch,
      addState,
      canLookup,
    };
    if (sameRead(current, read)) return;
    stopFile();
    serial += 1;
    current = read;
    opened.set(read);
    selected.set(0);
    error.set('');
    rows.set(localRows(read));
    list?.scrollToIndex({ index: 0, animated: false, viewPosition: 0 });
    loading.set(canLookup);
    wanted = canLookup ? read : null;
    if (wanted) void pump();
  });
  const command = (text: string) => matchComposerCommand(options.commands(), text);
  const runCommand = (
    target: Owner,
    text: string,
    command: ComposerCommand,
    argument: string | undefined,
    consume: boolean,
  ) => {
    const ticket = {
      owner: target,
      text,
      version: textVersion,
      confirmation: isSession(target) ? null : target.confirmation(),
      id: command.id,
    };
    if (
      pendingCommand &&
      pendingCommand.owner === target &&
      pendingCommand.text === text &&
      pendingCommand.version === textVersion &&
      pendingCommand.confirmation === ticket.confirmation &&
      pendingCommand.id === command.id
    )
      return;
    pendingCommand = ticket;
    const finish = (accepted: void | boolean) => {
      if (pendingCommand === ticket) pendingCommand = null;
      if (
        consume &&
        accepted !== false &&
        alive &&
        owner() === target &&
        textVersion === ticket.version &&
        (isSession(target) || target.confirmation() === ticket.confirmation) &&
        target.draft() === text
      ) {
        textVersion += 1;
        target.changeDraft('');
      }
    };
    try {
      const result = command.run(argument);
      if (result instanceof Promise)
        void result.then(finish, (reason) => {
          if (pendingCommand === ticket) pendingCommand = null;
          throw reason;
        });
      else finish(result);
    } catch (reason) {
      if (pendingCommand === ticket) pendingCommand = null;
      throw reason;
    }
  };
  const submitCommand = (target: Owner, text: string) => {
    const action = command(text);
    if (
      !action ||
      !options.active() ||
      owner() !== target ||
      target.draft() !== text ||
      !editable(target) ||
      composing()
    )
      return false;
    close();
    runCommand(target, text, action.found, action.argument || undefined, true);
    return true;
  };
  const accept = (action: { read: number; id: string }) => {
    const read = current;
    const item = rows().find((entry) => entry.id === action.id);
    if (
      !read ||
      action.read !== read.serial ||
      !item ||
      item.disabled ||
      !owns(read) ||
      queryComposing()
    )
      return;
    if (item.kind === 'directory' && read.explicit) {
      const target = queryInput();
      if (!target) return;
      directoryHint = { prefix: item.path, path: item.directory };
      target.focus();
      target.replaceRange({
        start: 0,
        end: read.inputQuery.length,
        text: item.path + '/',
        expectedText: read.inputQuery,
        expectedSelection: querySelection(),
      });
      return;
    }
    if (item.kind === 'source') {
      if (item.source === 'history') {
        if (isSession(read.owner)) openHistory(read.owner);
        return;
      }
      dismissed = null;
      query.set('');
      explicit.set(item.source);
      return;
    }
    read.editor.focus();
    if (item.kind === 'attachment') {
      close();
      if (isSession(read.owner))
        read.owner.attachments.open({ owner: read.owner.sessionId, value: true });
      else read.owner.openPicker(true);
      return;
    }
    if (item.kind === 'command') {
      const selected = options
        .commands()
        .find((entry) => entry.id === item.command.id && entry.trigger === item.command.trigger);
      if (!selected) return;
      close();
      if (!read.explicit) {
        if (!read.token?.leading) return;
      }
      runCommand(
        read.owner,
        read.text,
        selected,
        !read.explicit && selected.takesArgument
          ? read.text.slice(read.token!.end).trim() || undefined
          : undefined,
        !read.explicit,
      );
      return;
    }
    if (item.kind === 'directory') {
      if (read.token?.kind !== 'file') return;
      const invocation = fileInvocation(item.path + '/');
      directoryHint = { prefix: item.path, path: item.directory };
      close();
      read.editor.replaceRange({
        start: read.token.start,
        end: read.token.end,
        text: invocation.startsWith('@"') ? invocation.slice(0, -1) : invocation,
        expectedText: read.text,
        expectedSelection: read.selection,
      });
      return;
    }
    if (item.kind === 'template') {
      const { edit, pending: inserted } = createPendingTemplateInsert({
        owner: read.owner,
        editor: read.editor,
        text: read.text,
        selection: read.selection,
        token: read.token,
        content: item.content,
      });
      close();
      // Suppress immediate re-opening when inserted template text ends with a / or @ token.
      pendingInsert = inserted;
      void Promise.resolve(
        read.editor.replaceRange({
          ...edit,
          expectedText: read.text,
          expectedSelection: read.selection,
        }),
      ).then((applied) => {
        if (applied === false && pendingInsert === inserted) pendingInsert = null;
      });
      return;
    }
    if (item.kind === 'lazy-insert') {
      close();
      void item
        .resolve()
        .then((resolved) => {
          if (!alive || !resolved) return;
          const edit = referenceEdit(read.text, read.selection, read.token, resolved);
          read.editor.replaceRange({
            ...edit,
            expectedText: read.text,
            expectedSelection: read.selection,
          });
        })
        .catch(() => {});
      return;
    }
    const edit = referenceEdit(read.text, read.selection, read.token, item.insert);
    close();
    read.editor.replaceRange({
      ...edit,
      expectedText: read.text,
      expectedSelection: read.selection,
    });
  };
  const index = () => Math.min(selected(), Math.max(0, rows().length - 1));
  const move = (delta: number) => {
    const next = Math.max(0, Math.min(rows().length - 1, index() + delta));
    selected.set(next);
    list?.scrollToIndex({
      index: next,
      animated: false,
      viewPosition: delta > 0 ? 1 : 0,
    });
  };
  const acceptSelected = (action: { read: number }) => {
    if (!current || current.serial !== action.read || !owns(current)) return;
    const item = rows()[index()];
    if (item) accept(item.action);
  };
  effect(() => {
    const read = opened();
    if (!read || composing() || queryComposing()) return;
    const target = read.explicit && read.source !== 'add' ? queryInput() : read.editor;
    if (!target) return;
    const valid = () => current === read && owns(read);
    const select = () => acceptSelected({ read: read.serial });
    const unbind = [
      target.bindKey('escape', () => {
        if (valid()) dismiss();
      }),
    ];
    const hasChoices = rows().some((item) => !item.disabled);
    if (loading() || hasChoices) {
      unbind.push(
        target.bindKey(
          'down',
          () => {
            if (valid()) move(1);
          },
          {
            repeat: true,
          },
        ),
        target.bindKey(
          'up',
          () => {
            if (valid()) move(-1);
          },
          {
            repeat: true,
          },
        ),
        target.bindKey('enter', select),
      );
    }
    if (
      hasChoices &&
      (read.source === 'slash' ||
        read.source === 'skills' ||
        read.source === 'prompts' ||
        read.source === 'history' ||
        read.source === 'references')
    )
      unbind.push(target.bindKey('tab', select));
    return () => unbind.forEach((remove) => remove());
  });
  cleanup(() => {
    alive = false;
    hide();
  });
  return {
    rows,
    opened,
    loading,
    error,
    composing,
    accept,
    close,
    dismiss,
    index,
    query,
    queryComposing,
    paste: paste.paste,
    drop: paste.drop,
    pasteFocus: paste.focus,
    pasteBlur: paste.blur,
    clearedDraft(session: ComposerSession) {
      const cleared = clearedDraft();
      return cleared?.owner === session && session.draft() === '' ? cleared.text : null;
    },
    async clearDraft() {
      const owner = options.session();
      const target = editor();
      if (
        !alive ||
        !owner ||
        !target ||
        target.sessionId !== owner.sessionId ||
        !options.active() ||
        !owner.editable() ||
        owner.run() !== null ||
        composing()
      )
        return;
      const text = owner.draft();
      if (!text) return;
      const version = textVersion;
      const generation = ++clearGeneration;
      const applied = target.node.replaceRange({
        start: 0,
        end: text.length,
        text: '',
        expectedText: text,
        expectedSelection: selection(),
      });
      close();
      try {
        if (
          (await applied) &&
          generation === clearGeneration &&
          owner.run() === null &&
          alive &&
          options.session() === owner &&
          editor() === target &&
          textVersion <= version + 1
        )
          clearedDraft.set({ owner, text, version });
      } catch (reason) {
        if (alive && options.session() === owner && editor() === target)
          owner.attachments.reportError(reason);
      }
    },
    anchor: () =>
      opened()?.explicit
        ? addAnchor
        : platform.idiom === 'terminal'
          ? (caret() ?? editor()?.node.anchor)
          : caret(),
    addButton(node: ViewRef) {
      addAnchor = node;
    },
    attach(sessionId: string | null, node: ComposerEditor) {
      directoryHint = null;
      pendingInsert = null;
      forgetClearedDraft();
      editor.set({ sessionId, node });
      selection.set({ start: 0, end: 0 });
      caret.set(null);
      queryComposing.set(false);
      explicit.set(null);
    },
    change(target: Owner, text: string) {
      if (owner() !== target) return;
      textVersion += 1;
      if (platform.idiom !== 'terminal' && opened() === null) caret.set(null);
      target.changeDraft(text);
    },
    caret(target: Owner, event: CaretEvent) {
      if (owner() === target) caret.set(event.pageBounds);
    },
    selection(target: Owner, event: Selection) {
      if (owner() === target && !sameSelection(selection(), event)) selection.set({ ...event });
    },
    suppress(target: Owner, afterText: string) {
      const binding = editor();
      if (owner() !== target || !binding || binding.sessionId !== sessionId(target)) return;
      const beforeText = target.draft();
      const beforeSelection = { ...selection() };
      const afterCaret = afterText.length;
      explicit.set(null);
      hide();
      pendingInsert = {
        owner: target,
        editor: binding.node,
        beforeText,
        beforeSelection,
        afterText,
        afterSelection: { start: afterCaret, end: afterCaret },
      };
    },
    openHistory,
    toggleAdd(target: { owner: string | null }) {
      const currentOwner = owner();
      if (
        !currentOwner ||
        !options.active() ||
        ownerId(currentOwner) !== target.owner ||
        !editable(currentOwner) ||
        composing()
      )
        return;
      if (opened()?.source === 'add') {
        close();
        return;
      }
      editor()?.node.focus();
      dismissed = null;
      pendingInsert = null;
      query.set('');
      explicit.set('add');
    },
    isCommand: () => {
      const target = owner();
      return !!target && editable(target) && !!command(target.draft());
    },
    submitPending(target: Pending, text: string, expected?: string) {
      if (
        owner() !== target ||
        !options.active() ||
        target.sending() ||
        composing() ||
        target.draft() !== text ||
        (expected !== undefined && target.confirmation() !== expected)
      )
        return;
      if (!submitCommand(target, text)) target.submit(text, expected);
    },
    submit(owner: ComposerSession, event: { text: string }) {
      if (options.session() !== owner || !options.active() || composing()) return;
      if (submitCommand(owner, event.text)) return;
      if (!loading()) {
        forgetClearedDraft();
        owner.submit(event);
      }
    },
    send(action: SendAction) {
      const owner = options.session();
      if (!owner || !options.active() || owner.sessionId !== action.owner || composing()) return;
      if (!submitCommand(owner, action.text)) {
        forgetClearedDraft();
        owner.sendRendered(action);
        editor()?.node.focus();
      }
    },
    list(node: ListRef) {
      list = node;
    },
    queryInput(node: InputRef) {
      queryInput.set(
        inputEditor(node, {
          value: query,
          setValue: (value) => query.set(value),
          selection: querySelection,
          setSelection: (selection) => querySelection.set(selection),
          composing: queryComposing,
          focused: queryFocused,
        }),
      );
      querySelection.set({ start: 0, end: 0 });
      node.focus();
    },
    queryFocused,
    querySelection(event: Selection) {
      querySelection.set({ ...event });
    },
    queryComposition(event: { composing: boolean }) {
      queryComposing.set(event.composing);
    },
    acceptSelected,
    queryPlaceholder: () =>
      opened()?.source === 'history'
        ? tr('Search recent prompts…')
        : opened()?.source === 'files'
          ? tr('Search files…')
          : opened()?.source === 'commands'
            ? tr('Search commands…')
            : opened()?.source === 'prompts'
              ? tr('Search prompt templates…')
              : tr('Search skills…'),
    title: () =>
      opened()?.source === 'history'
        ? tr('Prompt history')
        : opened()?.source === 'add' || opened()?.source === 'references'
          ? tr('Add to message')
          : opened()?.source === 'files'
            ? tr('Files')
            : opened()?.source === 'commands'
              ? tr('Commands')
              : opened()?.source === 'prompts'
                ? tr('Prompt templates')
                : opened()?.source === 'slash'
                  ? tr('Commands, prompts, and skills')
                  : tr('Skills'),
    empty: () =>
      opened()?.source === 'history'
        ? tr('No matches.')
        : opened()?.source === 'references'
          ? tr('No matching references')
          : opened()?.source === 'files'
            ? tr('No matching files.')
            : opened()?.source === 'commands'
              ? tr('No matching commands.')
              : opened()?.source === 'prompts'
                ? promptTemplates.composerTemplates(options.rootId).length === 0
                  ? tr('No prompt templates yet.')
                  : tr('No matching prompt templates.')
                : opened()?.source === 'slash'
                  ? tr('No matching commands, prompts, or skills.')
                  : owner()?.backend() === null || owner()?.modelDetails().kind !== 'ready'
                    ? tr('Choose a model to browse skills.')
                    : tr('No matching skills.'),
  };
}

export type ComposerCompletionState = ReturnType<typeof createComposerCompletion>;
export type ComposerCompletionRow = Pick<
  Row,
  'action' | 'detail' | 'disabled' | 'divider' | 'heading' | 'icon' | 'id' | 'shortcut' | 'title'
>;
export type ComposerCompletionView = Pick<
  ComposerCompletionState,
  | 'accept'
  | 'acceptSelected'
  | 'anchor'
  | 'close'
  | 'dismiss'
  | 'empty'
  | 'index'
  | 'list'
  | 'query'
  | 'queryComposition'
  | 'queryFocused'
  | 'queryInput'
  | 'queryPlaceholder'
  | 'querySelection'
  | 'title'
> & {
  error(): string;
  loading(): boolean;
  opened(): Pick<Read, 'explicit' | 'serial' | 'source'> | null;
  queryComposing(): boolean;
  rows(): readonly ComposerCompletionRow[];
};

export function ComposerCompletion(props: { state: ComposerCompletionView }) {
  const theme = () => useResolvedTheme();
  const state = props.state;
  // The room on the side the menu went: held to it, the list scrolls instead of
  // the menu sliding over the line being typed.
  const room = signal<number | null>(null);
  const noteHeight = signal(0);
  // Hold the last open snapshot while AnimatedOverlay plays its 150ms exit transition
  // so width, offset, search bar, and rows never jump or collapse mid-exit.
  const lastOpened = signal<ReturnType<ComposerCompletionView['opened']>>(null);
  const lastRows = signal<readonly ComposerCompletionRow[]>([]);
  const lastEmpty = signal('');
  effect(() => {
    const current = state.opened();
    if (current !== null) {
      lastOpened.set(current);
      lastRows.set(state.rows());
      lastEmpty.set(state.empty());
    }
  });
  const shownOpened = () => state.opened() ?? lastOpened();
  const shownRows = () => (state.opened() !== null ? state.rows() : lastRows());
  const shownEmpty = () => (state.opened() !== null ? state.empty() : lastEmpty());
  return (
    <AnimatedOverlay
      open={state.opened() !== null && state.anchor() != null}
      anchor={state.anchor()}
      placement="top"
      align="start"
      // From the first line: the composer's top padding, then an 8pt gap;
      // when anchored directly to the `+` trigger button, sit cleanly 8pt above it.
      offset={shownOpened()?.explicit ? 8 : 20}
      margin={8}
      onPosition={({ available }) => room.set(available.height)}
      onPressOutside={state.close}
      onCancel={state.dismiss}
      onClosed={() => {
        if (state.opened() === null) {
          lastOpened.set(null);
          lastRows.set([]);
          lastEmpty.set('');
        }
      }}
      accessibilityLabel={state.title()}
      style={{
        ...floatingSurfaceStyle(theme()),
        width: Math.min(
          shownOpened()?.source === 'add' ? 264 : 440,
          Math.max(0, windowSize().width - 32),
        ),
        maxHeight: room() ?? Math.max(0, windowSize().height - 32),
      }}
    >
      <If when={shownOpened()?.explicit && shownOpened()?.source !== 'add'}>
        <View style={resolveMenuRowStyle(theme())}>
          <Icon name="search" color={theme().colors.muted} />
          <Input
            ref={state.queryInput}
            onFocus={() => state.queryFocused.set(true)}
            onBlur={() => state.queryFocused.set(false)}
            value={state.query()}
            onChange={({ value: text }) => state.query.set(text)}
            onSelectionChange={state.querySelection}
            onSubmit={inputAction(state.acceptSelected, {
              read: shownOpened()!.serial,
            })}
            onCompositionChange={state.queryComposition}
            placeholder={state.queryPlaceholder()}
            accessibilityLabel={state.queryPlaceholder()}
            style={{
              ...captionStyleOf(theme()),
              flex: 1,
              minWidth: 0,
              color: theme().colors.text,
              placeholderColor: theme().colors.muted,
            }}
          />
        </View>
        <View style={[resolveMenuSeparatorStyle(theme()), { pointerEvents: 'none' }]} />
      </If>
      <View style={{ flexShrink: 0 }} onLayout={({ bounds }) => noteHeight.set(bounds.size.height)}>
        <If when={state.loading()}>
          <Text style={noteStyle(theme())}>
            {shownOpened()?.source === 'references'
              ? tr('Loading…')
              : shownOpened()?.source === 'files'
                ? tr('Searching files…')
                : tr('Loading skills…')}
          </Text>
        </If>
        <If when={state.error()}>
          <Text
            style={[
              {
                ...noteStyle(theme()),
                color: resolveSurfaceStatusForeground(theme(), 'floating', 'danger'),
              },
              { userSelect: 'text' },
            ]}
          >
            {state.error()}
          </Text>
        </If>
      </View>
      <If when={!state.queryComposing()}>
        <List
          each={shownRows()}
          keyExtractor={(row) => row.id}
          ref={state.list}
          estimatedItemSize={ROW}
          style={{
            height: shownListHeight(
              shownRows(),
              Math.min(
                windowSize().height / 2,
                // The menu frame, status notes and search row sit above the list.
                (room() ?? Infinity) -
                  10 -
                  noteHeight() -
                  (shownOpened()?.explicit && shownOpened()?.source !== 'add' ? ROW + DIVIDER : 0),
              ),
            ),
            flexShrink: 1,
            minHeight: 0,
          }}
          empty={
            !state.loading() && !state.error() ? (
              <Text style={noteStyle(theme())}>{shownEmpty()}</Text>
            ) : (
              <View />
            )
          }
        >
          {(row, index) => (
            <View>
              <If when={row().divider && index() > 0}>
                <View style={[resolveMenuSeparatorStyle(theme()), { pointerEvents: 'none' }]} />
              </If>
              <If when={opensSection(shownRows(), index())}>
                <Text style={resolveMenuLabelStyle(theme())}>{row().heading}</Text>
              </If>
              <Button
                surface="floating"
                emphasis="quiet"
                accessibilityLabel={row().title}
                disabled={row().disabled}
                onPress={inputAction(state.accept, row().action)}
                style={{
                  ...resolveMenuRowStyle(theme()),
                  height: ROW,
                  backgroundColor:
                    state.index() === index() ? theme().surfaces.floating.states.hover : undefined,
                }}
                focusVisibleStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <Icon name={row().icon} size={14} color={theme().colors.secondary} />
                <View
                  style={{
                    flex: 1,
                    minWidth: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                  }}
                >
                  <Text
                    style={[
                      {
                        ...captionStyleOf(theme()),
                        color: theme().colors.text,
                        flexShrink: 0,
                        maxWidth: row().detail ? '62%' : '100%',
                      },
                      SINGLE_LINE_TEXT,
                    ]}
                  >
                    {row().title}
                  </Text>
                  <If when={row().detail}>
                    <Text
                      style={[
                        {
                          fontSize: FONT_SIZES.caption,
                          lineHeight: 16,
                          color: theme().colors.muted,
                          flex: 1,
                          minWidth: 0,
                        },
                        SINGLE_LINE_TEXT,
                      ]}
                    >
                      {row().detail}
                    </Text>
                  </If>
                </View>
                <If when={row().shortcut}>
                  <View
                    style={{
                      paddingHorizontal: 5,
                      paddingVertical: 1,
                      borderRadius: resolveThemeNominalRadius(theme(), 4),
                      backgroundColor: theme().surfaces.group.background,
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Text
                      style={{
                        fontSize: FONT_SIZES.micro,
                        lineHeight: 14,
                        color: theme().colors.muted,
                      }}
                    >
                      {row().shortcut}
                    </Text>
                  </View>
                </If>
                <If when={shownOpened()?.source === 'references' && state.index() === index()}>
                  <Text
                    style={{
                      fontSize: FONT_SIZES.caption,
                      lineHeight: 16,
                      color: theme().colors.muted,
                    }}
                  >
                    ↵
                  </Text>
                </If>
              </Button>
            </View>
          )}
        </List>
      </If>
    </AnimatedOverlay>
  );
}

/** Maka's own commands by what they do; a plugin's keep the command mark. */
const commandIcons: Partial<Record<string, IconName>> = {
  resume: 'conversation',
  find: 'search',
  new: 'plus',
  baka: 'baka',
  workspace: 'folder',
  model: 'thinking',
  settings: 'settings',
  memory: 'note',
  skills: 'book',
  agents: 'bot',
  mcp: 'link',
  files: 'file',
  goal: 'goal',
  compact: 'compaction',
  copy: 'copy',
  latest: 'latest',
  history: 'up',
  activity: 'activity',
  stop: 'stop',
};

const ROW = 32;
const HEADING = 28;
const DIVIDER = 9;
const opensSection = (rows: readonly ComposerCompletionRow[], index: number) =>
  !!rows[index]?.heading && rows[index]?.heading !== rows[index - 1]?.heading;
/** The list's height within `room`: all of it when it fits, else as many whole
 * rows as fit, so the menu's edge falls between rows rather than through one. */
const shownListHeight = (rows: readonly ComposerCompletionRow[], room: number) => {
  let bottom = 0;
  let shown = 0;
  rows.forEach((row, index) => {
    bottom +=
      ROW + (opensSection(rows, index) ? HEADING : 0) + (row.divider && index > 0 ? DIVIDER : 0);
    if (bottom <= room) shown = bottom;
  });
  return Math.max(ROW, shown);
};
const noteStyle = (t: ResolvedTheme) => ({
  ...resolveMenuDetailTextStyle(t),
  color: t.surfaces.floating.foregrounds.muted,
  paddingHorizontal: 8,
  paddingVertical: 8,
});
