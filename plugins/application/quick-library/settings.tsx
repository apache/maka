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

import { randomUUID } from 'crypto';
import { createSettingsDiscard } from '../../../products/maka/workbench/app/settingsDiscard';
import type { SettingsPageInput } from '../../../packages/plugin-sdk/src/workbench-views';
import {
  cleanup,
  computed,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type Signal,
} from 'nsh';
import {
  SettingsBody,
  SettingsDiscard,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  settingsInset,
} from '../../../products/maka/workbench/app/SettingsPage';
import { SettingsEditor, SettingsField } from '../../../products/maka/workbench/app/SettingsField';
import { tr } from '../../../products/maka/workbench/app/locale';
import {
  FONT_WEIGHTS,
  proportionalLineHeight,
  resolveSurfaceStatusForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { errorText, renderText } from '../../../products/maka/workbench/app/text';
import {
  availableSearchPresets,
  compactSnippetPreview,
  draftDefaultTrigger,
  draftProblem,
  isTemplate,
  linkScopeTriggers,
  normalizeLinkAlias,
  SNIPPET_PLACEHOLDERS,
  upsertLibraryItem,
  websiteUrl,
  type LibraryDraft,
  type LibraryItem,
  type LibraryKind,
  type SearchEnginePreset,
} from './library';

export type Library = {
  items: Signal<readonly LibraryItem[] | null>;
  failure: Signal<unknown>;
  requestEdit(id: string, kind: LibraryKind): () => void;
  takePendingEdit(kind: LibraryKind): string | null;
  save(next: readonly LibraryItem[], report?: (reason: unknown) => void): void;
};

const sections: readonly { kind: LibraryKind; title(): string; value(): string }[] = [
  { kind: 'snippet', title: () => tr('Snippets'), value: () => tr('Content') },
  { kind: 'link', title: () => tr('Links'), value: () => tr('URL') },
];

function rowDescription(item: LibraryItem): string {
  const preview = compactSnippetPreview(item.value);
  if (item.kind !== 'link' || !isTemplate(item)) return preview;
  const trigger = linkScopeTriggers(item).triggers[0];
  return trigger ? `${trigger} · ${preview}` : preview;
}

function Section(props: {
  section: (typeof sections)[number];
  library: Library;
  draft: Signal<LibraryDraft | null>;
}): JSX.Element {
  const { library, draft, section } = props;
  const theme = () => useResolvedTheme();
  const isCompact = () => windowSize().height < 480;
  const armed = signal<string | null>(null);
  const items = computed(() =>
    (library.items() ?? []).filter((item) => item.kind === section.kind),
  );
  const editing = () => draft()?.kind === section.kind;
  const showAliasField = () =>
    section.kind === 'link' &&
    draft() !== null &&
    (draft()!.searchEngine === true ||
      draft()!.value.includes('{query}') ||
      Boolean(draft()!.alias));
  const edit = (patch: Partial<LibraryDraft>) => draft.set({ ...draft()!, ...patch });
  const remove = (item: LibraryItem) => {
    if (armed() !== item.id) {
      armed.set(item.id);
      return;
    }
    armed.set(null);
    if (draft()?.id === item.id) draft.set(null);
    library.save((library.items() ?? []).filter((other) => other.id !== item.id));
  };
  return (
    <SettingsSection
      title={section.title()}
      note={
        section.kind === 'link'
          ? tr('Put {query} in a URL to search after its name or directly from the quick launcher.')
          : tr('Use {placeholders} to insert dynamic values when copied.', {
              placeholders: SNIPPET_PLACEHOLDERS.join(', '),
            })
      }
      trailing={
        <>
          <If when={section.kind === 'link'}>
            <SettingsButton
              label={tr('Add search engine')}
              disabled={library.items() === null}
              onPress={() =>
                draft.set({
                  id: null,
                  kind: 'link',
                  name: '',
                  value: '',
                  alias: '',
                  searchEngine: true,
                })
              }
            />
          </If>
          <SettingsButton
            icon="plus"
            iconOnly
            tone="quiet"
            label={tr('Add to {section}', { section: section.title() })}
            disabled={library.items() === null}
            onPress={() =>
              draft.set({ id: null, kind: section.kind, name: '', value: '', alias: '' })
            }
          />
        </>
      }
    >
      <If when={items().length === 0 && !editing()}>
        <SettingsRow label={tr('Nothing here yet')} tone="muted" />
      </If>
      <Each of={items()} key={(item: LibraryItem) => item.id}>
        {(item) => (
          <SettingsRow
            label={item().name}
            description={rowDescription(item())}
            trailing={
              <>
                <SettingsButton
                  icon="edit"
                  iconOnly
                  tone="quiet"
                  label={tr('Edit')}
                  onPress={() => draft.set({ ...item(), alias: item().alias ?? '' })}
                />
                <SettingsButton
                  icon={armed() === item().id ? undefined : 'trash'}
                  iconOnly={armed() !== item().id}
                  tone={armed() === item().id ? 'danger' : 'quiet'}
                  label={armed() === item().id ? tr('Confirm delete') : tr('Delete')}
                  onPress={() => remove(item())}
                />
              </>
            }
          />
        )}
      </Each>
      <If when={editing()}>
        <SettingsField
          label={tr('Name')}
          autoFocus
          value={draft()!.name}
          change={(name) => edit({ name })}
        />
        <If
          when={section.kind === 'link'}
          else={
            <View style={{ gap: 8 }}>
              <Text
                style={{
                  color: theme().surfaces.group.foregrounds.secondary,
                  fontSize: theme().typography.fontSizes.secondary,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {section.value()}
              </Text>
              <View style={{ height: isCompact() ? 96 : 120 }}>
                <SettingsEditor
                  label={section.value()}
                  value={draft()!.value}
                  change={(value) => edit({ value })}
                />
              </View>
            </View>
          }
        >
          <SettingsField
            label={section.value()}
            placeholder={draft()!.searchEngine ? 'example.com/search?q={query}' : 'example.com'}
            value={draft()!.value}
            change={(value) => edit({ value })}
          />
        </If>
        <If when={showAliasField()}>
          <SettingsField
            label={tr('Alias')}
            placeholder={draftDefaultTrigger(draft()!)}
            value={draft()!.alias ?? ''}
            change={(alias) => edit({ alias })}
          />
        </If>
      </If>
    </SettingsSection>
  );
}

export function LibrarySettings(props: {
  library: Library;
  kind: LibraryKind;
  input: SettingsPageInput | undefined;
}) {
  const { library } = props;
  const theme = () => useResolvedTheme();
  const pendingEditId = library.takePendingEdit(props.kind);
  const initialItem =
    pendingEditId === null
      ? undefined
      : untracked(library.items)?.find(
          (item) => item.id === pendingEditId && item.kind === props.kind,
        );
  const draft = signal<LibraryDraft | null>(
    initialItem ? { ...initialItem, alias: initialItem.alias ?? '' } : null,
  );
  const discard = createSettingsDiscard(
    () => {
      const form = draft();
      if (!form) return false;
      const saved = library.items()?.find((item) => item.id === form.id);
      return (
        form.name !== (saved?.name ?? '') ||
        form.value !== (saved?.value ?? '') ||
        (form.alias ?? '') !== (saved?.alias ?? '')
      );
    },
    () => draft.set(null),
  );
  const parent = props.input?.settings;
  if (parent)
    cleanup(
      parent.attach({
        title: () => sections.find((section) => section.kind === props.kind)!.title(),
        navigation: () => draft()?.id ?? (draft() ? 'new' : ''),
        nested: () => draft() !== null,
        leave: discard.leave,
        back() {
          if (discard.back()) return false;
          if (!draft()) return true;
          draft.set(null);
          return false;
        },
      }),
    );
  const problem = computed(() => {
    const current = draft();
    return current === null ? null : draftProblem(current, library.items() ?? []);
  });
  const presets = computed(() => {
    if (props.kind !== 'link') return [];
    const current = library.items();
    return current === null ? [] : availableSearchPresets(current);
  });
  const addPreset = (preset: SearchEnginePreset) => {
    const existing = library.items();
    if (existing === null) return;
    if (!availableSearchPresets(existing).some((candidate) => candidate.url === preset.url)) return;
    library.save([
      ...existing,
      {
        id: randomUUID(),
        kind: 'link',
        name: preset.name,
        value: preset.url,
      },
    ]);
  };
  const save = () => {
    const current = draft()!;
    const existing = library.items() ?? [];
    if (draftProblem(current, existing) !== null) return;
    const value = current.kind === 'link' ? websiteUrl(current.value) : current.value;
    if (value === null) return;
    const alias =
      current.kind === 'link' && value.includes('{query}')
        ? normalizeLinkAlias(current.alias)
        : undefined;
    const item: LibraryItem = {
      id: current.id ?? randomUUID(),
      kind: current.kind,
      name: current.name.trim(),
      value,
      ...(alias ? { alias } : {}),
    };
    library.save(upsertLibraryItem(existing, item));
    draft.set(null);
  };
  return (
    <>
      <SettingsBody
        footerShown={draft() !== null}
        footer={
          <>
            <If when={problem() !== null}>
              <Text
                style={{
                  flex: 1,
                  minWidth: 0,
                  fontSize: theme().typography.fontSizes.small,
                  lineHeight: proportionalLineHeight(
                    theme().typography.fontSizes.small,
                    theme().terminal,
                  ),
                  color: resolveSurfaceStatusForeground(theme(), 'panel', 'danger'),
                  userSelect: 'text',
                }}
              >
                {(() => {
                  const issue = problem()!;
                  return issue.key === 'Used by {title}'
                    ? tr(issue.key, issue.values)
                    : tr(issue.key);
                })()}
              </Text>
            </If>
            <If when={draft() !== null}>
              <SettingsButton label={tr('Cancel')} tone="quiet" onPress={() => draft.set(null)} />
              <SettingsButton
                label={tr('Save')}
                tone="primary"
                disabled={problem() !== null}
                onPress={save}
              />
            </If>
          </>
        }
      >
        <If when={library.failure() !== null}>
          <SettingsProblem
            message={renderText(errorText(library.failure(), 'Could not load or save shortcuts.'))}
          />
        </If>
        <Each
          of={sections.filter((section) => section.kind === props.kind)}
          key={(section: (typeof sections)[number]) => section.kind}
        >
          {(section) => <Section section={section()} library={library} draft={draft} />}
        </Each>
        <If when={props.kind === 'link' && draft() === null && presets().length > 0}>
          <SettingsSection title={tr('Quick presets')}>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                gap: 8,
                paddingHorizontal: settingsInset,
                paddingVertical: 10,
              }}
            >
              <Each of={presets()} key={(preset: SearchEnginePreset) => preset.url}>
                {(preset) => (
                  <SettingsButton
                    icon="plus"
                    label={preset().name}
                    accessibilityLabel={tr('Add {name}', { name: preset().name })}
                    onPress={() => addPreset(preset())}
                  />
                )}
              </Each>
            </View>
          </SettingsSection>
        </If>
      </SettingsBody>
      <If when={discard.asking()}>
        <SettingsDiscard
          name={
            draft()?.name.trim() || sections.find((section) => section.kind === props.kind)!.title()
          }
          onDiscard={discard.discard}
          onKeep={discard.keep}
        />
      </If>
    </>
  );
}
