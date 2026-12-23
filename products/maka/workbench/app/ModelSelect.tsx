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

import { ModelSourceIcon } from './BrandIcon';
import {
  batch,
  cleanup,
  computed,
  effect,
  inputAction,
  keymap,
  List,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
  type ListRef,
} from 'nsh';
import { Input, Popover } from 'nsh/base';
import type { AgentModelsPage } from '../../../../packages/plugin-sdk/src/generated/runtime';
import type { ConversationHandle } from '../../../../plugins/agent/conversations/ui/Conversation';
import { delayed } from './delayed';
import { useHost } from './host';
import { Icon } from './Icon';
import { tr } from './locale';
import {
  availableSpeeds,
  effectiveThinkingLevel,
  effortCaption,
  effortLabel,
  groupModelChoices,
  modelCaption,
  routeKey,
  sameBackend,
  sameRoute,
  selectionForChoice,
  serviceTier,
  speedCaption,
  thinkingLevel,
  withThinkingLevel,
  type BackendIdentity,
  type ModelBackend,
  type ModelChoice,
  type ModelSourceGroup,
} from './modelSelection';
import { createText, errorText, UiError } from './text';
import { useToolbarCompact } from './composerToolbar';
import {
  Button,
  C,
  captionTextStyle,
  composerToolbarChevronSize,
  composerToolbarControlStyle,
  controlDisabledStyle,
  dropdownMotionProps,
  floatingStyle,
  fontSizes,
  fontWeights,
  isTouchIdiom,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  radius,
  SearchClearButton,
  shortcut,
  singleLineText,
  stateLayer,
  textTooltip,
} from './ui';

type SelectionAction = {
  instance: number;
  sessionId: string;
  expected: BackendIdentity;
  backend: ModelBackend;
  label?: string | null;
};
type EffortAction = SelectionAction & { level: string };
type ModelsPage = Extract<AgentModelsPage, { kind: 'ready' }>;
type ModelMenuHandle = { instance: number; cancel(): void; dismiss(): void };
type ModelTarget = { sessionId: string; instance: number | null };
type ModelOwner = Pick<
  ConversationHandle,
  'sessionId' | 'backend' | 'modelDetails' | 'refreshModel'
>;

const rowHeight = () => (platform.idiom === 'terminal' ? 16 : isTouchIdiom() ? 36 : 32);
const hairlineSeparatorStyle = () => ({
  height: 1,
  backgroundColor: C.lineSoft,
  marginVertical: 4,
  marginHorizontal: 6,
});
const metaTextStyle = () => ({
  fontSize: fontSizes.small,
  lineHeight: 16,
  color: C.muted,
});
const noteStyle = () => ({
  ...menuDetailTextStyle,
  color: C.muted,
  paddingHorizontal: 8,
  paddingTop: 4,
  paddingBottom: 8,
});

export function ModelSelect(props: {
  owner: ModelOwner;
  running?(): boolean;
  instance(): number | null;
  current(): boolean;
  toggle(target: ModelTarget): void;
  close(instance: number): boolean;
  select(instance: number, backend: ModelBackend, label?: string | null): Promise<void>;
  manage(target: { sessionId: string; instance: number }): void;
}) {
  const owner = props.owner;
  let menu: ModelMenuHandle | null = null;
  const changed = computed(() => {
    const instance = props.instance();
    return ({ open: next, reason }: { open: boolean; reason: string }) => {
      if (!props.current() || props.instance() !== instance) return;
      if (next) {
        if (instance === null) props.toggle({ sessionId: owner.sessionId, instance });
      } else if (instance !== null && menu?.instance === instance) {
        if (reason === 'cancel') menu.cancel();
        else menu.dismiss();
      }
    };
  });
  const model = () => {
    const details = owner.modelDetails();
    if (details.kind === 'ready' && selectionForChoice(owner.backend(), details.choice)) {
      return details.choice.hostName
        ? `${details.choice.label} · ${details.choice.hostName}`
        : details.choice.label;
    }
    return modelCaption(owner.backend(), details);
  };
  const compactEffort = () => effortCaption(owner.backend(), owner.modelDetails());
  const modifiers = () =>
    [compactEffort(), speedCaption(owner.backend(), owner.modelDetails())]
      .filter(Boolean)
      .join(' · ');
  const triggerLabel = () => {
    const suffix = useToolbarCompact() ? '' : modifiers();
    return suffix ? `${model()} · ${suffix}` : model();
  };
  const tooltipLabel = () =>
    [modelCaption(owner.backend(), owner.modelDetails()), modifiers()].filter(Boolean).join(' · ');
  return (
    <Popover
      open={props.instance() !== null}
      onOpenChange={changed()}
      placement="top"
      align="end"
      offset={8}
      margin={8}
      {...dropdownMotionProps('top', 'end')}
      style={{ minWidth: 0, flexShrink: 1, maxWidth: '100%', alignItems: 'flex-end' }}
      popupStyle={{
        ...floatingStyle(),
        width: Math.min(
          platform.idiom === 'terminal' ? 420 : 284,
          Math.max(0, windowSize().width - 16),
        ),
        maxHeight: Math.min(520, Math.max(0, windowSize().height - 16)),
      }}
      trigger={
        <Button
          accessibilityLabel={tr(
            props.running?.() ? 'Model for queued and future messages' : 'Choose model and effort',
          )}
          tooltip={textTooltip(() =>
            props.instance() !== null
              ? undefined
              : `${tooltipLabel()} · ${shortcut(tr(props.running?.() ? 'Model for queued and future messages' : 'Choose model and effort'), 'mod+g')}`,
          )}
          style={{
            ...composerToolbarControlStyle(),
            maxWidth: '100%',
            minWidth: 0,
            flexDirection: 'row',
            justifyContent: 'flex-end',
            alignItems: 'center',
            gap: platform.idiom === 'terminal' ? 8 : 4,
          }}
          hoverStyle={{ backgroundColor: stateLayer('hover') }}
          activeStyle={{ backgroundColor: stateLayer('press') }}
        >
          <Text
            style={[
              {
                ...captionTextStyle,
                color: owner.backend() ? C.secondary : C.warning,
                minWidth: 0,
                flexShrink: 1,
              },
              singleLineText,
            ]}
          >
            {triggerLabel()}
          </Text>
          <If when={useToolbarCompact() && Boolean(compactEffort())}>
            <View
              style={{
                paddingHorizontal: 5,
                borderRadius: radius(4),
                backgroundColor: C.card,
                maxWidth: 96,
                flexShrink: 1,
                minWidth: 0,
              }}
            >
              <Text
                style={[
                  {
                    fontSize: fontSizes.caption,
                    lineHeight: 16,
                    color: C.muted,
                  },
                  singleLineText,
                ]}
              >
                {compactEffort()}
              </Text>
            </View>
          </If>
          <Icon name="down" size={composerToolbarChevronSize} color={C.muted} />
        </Button>
      }
    >
      <If when={props.running?.()}>
        <Text style={noteStyle()}>{tr('Model for queued and future messages')}</Text>
      </If>
      <Each
        of={props.instance() === null ? [] : [props.instance()!]}
        key={(instance: number) => instance}
      >
        {(opening) => {
          const instance = opening();
          return (
            <ModelMenu
              owner={owner}
              instance={instance}
              current={() => props.current() && props.instance() === instance}
              close={props.close}
              select={(backend, label) => props.select(instance, backend, label)}
              manage={() => {
                if (props.current() && props.instance() === instance)
                  props.manage({ sessionId: owner.sessionId, instance });
              }}
              attach={(handle) => {
                menu = handle;
              }}
              detach={(handle) => {
                if (menu === handle) menu = null;
              }}
            />
          );
        }}
      </Each>
    </Popover>
  );
}

function ModelMenu(props: {
  owner: ModelOwner;
  instance: number;
  current(): boolean;
  close(instance: number): boolean;
  select(backend: ModelBackend, label?: string | null): Promise<void>;
  manage(): void;
  attach(handle: ModelMenuHandle): void;
  detach(handle: ModelMenuHandle): void;
}) {
  const host = useHost();
  const owner = props.owner;
  const query = signal('');
  const page = signal<ModelsPage | null>(null);
  const choices = () => page()?.choices ?? [];
  const selected = signal(0);
  const keyboardNav = signal(false);
  const cascadeOpen = signal<string | null>(null);
  const drillView = signal<string | null>(null);
  const loading = signal(false);
  const refreshing = signal(false);
  const pending = signal(false);
  const saving = delayed(pending);
  const error = createText();
  let alive = true;
  let generation = 0;
  let modelsQueued = false;
  let restartQueued = false;
  let pageSearch = '';
  let watchedPage: ModelsPage | null = null;
  let subscription: { close(): Promise<void> } | null = null;
  const searchFocused = signal(false);
  let list: ListRef | undefined;

  const useCascade = () =>
    platform.idiom !== 'terminal' && !isTouchIdiom() && windowSize().width >= 540;

  effect(() => {
    if (!searchFocused()) return;
    cleanup(keymap.bind('up', () => move(-1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('down', () => move(1), { when: 'always', repeat: true }));
    cleanup(keymap.bind('enter', activate, { when: 'always' }));
    cleanup(keymap.bind('escape', cancel, { when: 'always' }));
    cleanup(
      keymap.bind(
        'right',
        () => {
          if (query().length > 0) return;
          const entry = navEntries()[index()];
          if (entry?.kind !== 'group') return;
          if (useCascade()) cascadeOpen.set(entry.key);
          else drillView.set(entry.key);
        },
        { when: 'always' },
      ),
    );
    cleanup(
      keymap.bind(
        'left',
        () => {
          if (query().length > 0) return;
          if (cascadeOpen() !== null) cascadeOpen.set(null);
        },
        { when: 'always' },
      ),
    );
  });
  effect(() => {
    const valid = (target: string | null) => {
      if (target === null) return true;
      if (target === 'effort') return hasEffortControls();
      if (target === 'speed') return speeds().length > 0;
      if (target.startsWith('group:')) {
        const key = target.slice('group:'.length);
        return groups().some((group) => group.key === key && group.choices.length > 1);
      }
      return false;
    };
    if (!valid(cascadeOpen())) cascadeOpen.set(null);
    if (!valid(drillView())) drillView.set(null);
  });
  cleanup(() => {
    alive = false;
    generation += 1;
    void subscription?.close();
  });

  const active = () => alive && props.current();
  const readyChoice = () => {
    const details = owner.modelDetails();
    return details.kind === 'ready' && selectionForChoice(owner.backend(), details.choice)
      ? details.choice
      : null;
  };
  const speeds = computed(() => availableSpeeds(readyChoice()));
  const hasEffortControls = () => {
    const choice = readyChoice();
    return (
      choice !== null &&
      (choice.thinkingLevels.length > 0 ||
        thinkingLevel(selectionForChoice(owner.backend(), choice)) != null)
    );
  };

  const action = (
    backend: ModelBackend,
    label: string | null = readyChoice()?.label ?? null,
  ): SelectionAction => ({
    instance: props.instance,
    sessionId: owner.sessionId,
    expected: owner.backend(),
    backend,
    label,
  });
  const submit = async (request: SelectionAction) => {
    if (
      !active() ||
      pending() ||
      request.instance !== props.instance ||
      request.sessionId !== owner.sessionId ||
      !sameBackend(request.expected, owner.backend())
    )
      return;
    if (sameBackend(request.backend, request.expected)) return;
    pending.set(true);
    error.set('');
    try {
      await props.select(request.backend, request.label ?? null);
    } catch (reason) {
      if (active()) error.set(errorText(reason, 'Could not change the model.'));
    } finally {
      if (alive) pending.set(false);
    }
  };
  const selectEffort = (request: EffortAction) => {
    const choice = readyChoice();
    if (
      !choice ||
      !selectionForChoice(request.backend, choice) ||
      !choice.thinkingLevels.includes(request.level) ||
      effectiveThinkingLevel(request.backend, choice) !== request.level
    )
      return;
    void submit(request);
  };
  const resetEffort = (request: SelectionAction) => {
    const choice = readyChoice();
    if (
      !choice ||
      !selectionForChoice(request.backend, choice) ||
      choice.defaultThinkingLevel != null ||
      thinkingLevel(request.backend) !== null
    )
      return;
    void submit(request);
  };

  type NavEntry =
    | { kind: 'choice'; choice: ModelChoice; key: string }
    | { kind: 'group'; group: ModelSourceGroup; key: string };
  const routeId = (choice: ModelChoice) => routeKey(choice.selection);
  const groups = computed(() => groupModelChoices(choices()));
  const searching = () => query().trim().length > 0;
  // Flat navigable choices are shown directly when searching or when there is a single provider.
  const flatChoices = computed(() =>
    searching()
      ? choices()
      : groups().length === 1
        ? groups()[0]!.choices
        : groups()
            .filter((group) => group.choices.length === 1)
            .map((group) => group.choices[0]!),
  );
  const flatIds = computed(() => flatChoices().map(routeId));
  const flatById = computed(
    () => new Map(flatChoices().map((choice) => [routeId(choice), choice])),
  );
  const navEntries = computed<NavEntry[]>(() =>
    searching() || groups().length === 1
      ? flatChoices().map((choice) => ({ kind: 'choice' as const, choice, key: routeId(choice) }))
      : groups().map((group) =>
          group.choices.length === 1
            ? {
                kind: 'choice' as const,
                choice: group.choices[0]!,
                key: routeId(group.choices[0]!),
              }
            : { kind: 'group' as const, group, key: `group:${group.key}` },
        ),
  );

  const loadModels = async (restart = false) => {
    if (!active() || (!restart && !page()?.next)) return;
    if (restart) {
      generation += 1;
      restartQueued = true;
    }
    modelsQueued = true;
    if (loading()) return;
    loading.set(true);
    error.set('');
    try {
      do {
        modelsQueued = false;
        const reset = restartQueued;
        restartQueued = false;
        const reading = generation;
        const search = query();
        const sameSearch = search === pageSearch;
        const focused = () => {
          if (!sameSearch) return undefined;
          const entry = navEntries()[index()];
          return entry?.kind === 'choice' ? entry.choice : undefined;
        };
        // Drain all pages on unfiltered open (capped at 2048) so a large first provider
        // never hides subsequent providers from the two-level group list.
        const count = reset ? (search ? 64 : 2048) : 0;
        let firstPage = reset && !search ? watchedPage : null;
        let previousPage = reset ? null : page();
        let changed = false;
        try {
          do {
            if (previousPage && !previousPage.next) break;
            const result: AgentModelsPage =
              firstPage ??
              (await host.query(
                'agent',
                'models',
                previousPage?.next
                  ? { kind: 'continue', revision: previousPage.revision, cursor: previousPage.next }
                  : { kind: 'start', query: search },
              ));
            firstPage = null;
            if (!active() || reading !== generation) break;
            if (result.kind === 'changed') {
              if (changed)
                throw new UiError(
                  'The model catalog keeps changing. Retry to read the current choices.',
                );
              changed = true;
              previousPage = null;
              continue;
            }
            const nextPage: ModelsPage = previousPage
              ? { ...result, choices: [...previousPage.choices, ...result.choices] }
              : result;
            refreshing.set(result.refreshing);
            if (
              nextPage.next &&
              (nextPage.choices.length < count ||
                (focused() &&
                  !nextPage.choices.some((choice) =>
                    sameRoute(focused()!.selection, choice.selection),
                  )))
            ) {
              previousPage = nextPage;
              continue;
            }
            const focus = focused()?.selection ?? (!search ? owner.backend() : null);
            const nextGroups = groupModelChoices(nextPage.choices);
            const grouped = !search.trim() && nextGroups.length > 1;
            const nextCount = grouped ? nextGroups.length : nextPage.choices.length;
            const currentIndex = focus
              ? grouped
                ? nextGroups.findIndex((group) =>
                    group.choices.some((choice) => selectionForChoice(focus, choice)),
                  )
                : nextPage.choices.findIndex((choice) => selectionForChoice(focus, choice))
              : -1;
            batch(() => {
              page.set(nextPage);
              pageSearch = search;
              selected.set(
                currentIndex >= 0 ? currentIndex : Math.min(selected(), Math.max(0, nextCount - 1)),
              );
            });
            break;
          } while (active() && reading === generation);
        } catch (reason) {
          if (active() && reading === generation) {
            modelsQueued = false;
            error.set(errorText(reason, 'Could not load models.'));
          }
        }
      } while (active() && modelsQueued);
    } finally {
      if (alive) loading.set(false);
    }
  };

  void (async () => {
    try {
      const opened = await host.subscribe('agent', 'watchModels', {});
      if (!active()) {
        await opened.close();
        return;
      }
      subscription = opened;
      for (;;) {
        const result = await opened.next();
        if (!active() || result === null) break;
        if (result.kind !== 'ready') continue;
        watchedPage = result;
        refreshing.set(result.refreshing);
        if (page()?.revision !== result.revision) {
          void loadModels(true);
          void owner.refreshModel();
        }
      }
    } catch (reason) {
      if (active()) error.set(errorText(reason, 'Could not load models.'));
    } finally {
      watchedPage = null;
    }
  })();

  const retryCatalog = () => {
    if (!active() || pending()) return;
    watchedPage = null;
    void loadModels(true);
  };
  const retryPolicy = () => {
    if (active() && !pending()) void owner.refreshModel();
  };
  const index = () => Math.min(selected(), Math.max(0, navEntries().length - 1));
  // Snap scroll viewports to whole rows so the bottom edge never cuts a label in half.
  const maxVisibleRows = (cap = 7, reserve = 240) => {
    const itemH = rowHeight();
    const available = Math.max(itemH * 3, windowSize().height - reserve);
    return Math.max(3, Math.min(cap, Math.floor(available / itemH)));
  };
  const modelAction = (choice: ModelChoice) =>
    action(selectionForChoice(owner.backend(), choice) ?? choice.selection, choice.label);
  const move = (delta: number) => {
    const total = navEntries().length;
    if (total === 0) return;
    const next = Math.max(0, Math.min(total - 1, index() + delta));
    batch(() => {
      cascadeOpen.set(null);
      keyboardNav.set(true);
      selected.set(next);
    });
    if (searching() || groups().length === 1) {
      list?.scrollToIndex({ index: next, animated: false, viewPosition: delta > 0 ? 1 : 0 });
      if (next >= total - 2) void loadModels();
    }
  };
  const activate = () => {
    const entry = navEntries()[index()];
    if (!entry) return;
    if (entry.kind === 'choice') {
      void submit(modelAction(entry.choice));
      return;
    }
    if (useCascade()) cascadeOpen.set(cascadeOpen() === entry.key ? null : entry.key);
    else drillView.set(entry.key);
  };
  const dismiss = () => {
    if (active()) props.close(props.instance);
  };
  const cancel = () => {
    if (cascadeOpen() !== null) {
      cascadeOpen.set(null);
      return;
    }
    if (drillView() !== null) {
      drillView.set(null);
      return;
    }
    dismiss();
  };

  const handle: ModelMenuHandle = {
    instance: props.instance,
    cancel,
    dismiss,
  };
  props.attach(handle);
  cleanup(() => props.detach(handle));

  const renderChoiceRow = (
    choice: () => ModelChoice,
    options: {
      showSource?: () => boolean;
      showIcon?: () => boolean;
      keyboardIndex?: () => number;
      onHoverRow?: () => void;
    } = {},
  ) => {
    const checked = () => selectionForChoice(owner.backend(), choice()) !== null;
    const highlighted = () =>
      options.keyboardIndex !== undefined &&
      keyboardNav() &&
      navEntries()[index()]?.key === routeId(choice());
    return (
      <Button
        accessibilityLabel={tr('Use {model} · {connection}', {
          model: choice().label,
          connection: choice().hostName
            ? `${choice().hostName} · ${choice().sourceName}`
            : choice().sourceName,
        })}
        disabled={pending()}
        selected={checked()}
        onMouseEnter={() => {
          options.onHoverRow?.();
          if (options.keyboardIndex !== undefined) {
            keyboardNav.set(false);
            selected.set(options.keyboardIndex());
          }
        }}
        onPress={inputAction(submit, modelAction(choice()))}
        style={{
          ...menuRowStyle(),
          minHeight: rowHeight(),
          height: rowHeight(),
          paddingVertical: 0,
          borderRadius: radius(8),
          backgroundColor: highlighted() ? stateLayer('hover') : undefined,
        }}
        focusVisibleStyle={menuRowHoverStyle()}
        disabledStyle={saving() ? controlDisabledStyle : undefined}
      >
        <If when={Boolean(options.showIcon?.())}>
          <ModelSourceIcon choice={choice()} size={15} />
        </If>
        <Text
          style={[
            {
              ...captionTextStyle,
              fontWeight: checked() ? fontWeights.medium : fontWeights.regular,
              color: C.text,
              flex: 1,
              minWidth: 0,
            },
            singleLineText,
          ]}
        >
          {choice().label}
        </Text>
        <If when={Boolean(options.showSource?.())}>
          <Text
            style={[
              {
                ...metaTextStyle(),
                flexShrink: 1,
                maxWidth: 96,
              },
              singleLineText,
            ]}
          >
            {choice().hostName
              ? `${choice().hostName} · ${choice().sourceName}`
              : choice().sourceName}
          </Text>
        </If>
        <View
          style={[
            { width: 16, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
            { pointerEvents: 'none' },
          ]}
        >
          <If when={checked()}>
            <Icon name="check" size={14} color={C.accentText} />
          </If>
        </View>
      </Button>
    );
  };

  const renderGroupChoices = (group: () => ModelSourceGroup) => {
    const groupIds = computed(() => group().choices.map(routeId));
    const groupById = computed(
      () => new Map(group().choices.map((choice) => [routeId(choice), choice])),
    );
    const maxRows = () => maxVisibleRows(8, 64);
    const listHeight = () => Math.min(group().choices.length, maxRows()) * rowHeight();
    return (
      <List
        each={groupIds()}
        estimatedItemSize={rowHeight()}
        style={{
          height: listHeight(),
          minHeight: rowHeight(),
          maxHeight: maxRows() * rowHeight(),
          flexShrink: 1,
        }}
      >
        {(id) => (
          <Each<string> of={[id()]} key={(key: string) => key}>
            {(key) => {
              const initial = groupById().get(key());
              if (!initial) return <View />;
              return renderChoiceRow(() => groupById().get(key()) ?? initial);
            }}
          </Each>
        )}
      </List>
    );
  };

  const renderEffortItems = (closeAfter = false) => (
    <Each<ModelChoice>
      of={readyChoice() ? [readyChoice()!] : []}
      key={(choice: ModelChoice) => routeId(choice)}
    >
      {(item) => (
        <View>
          <Each<string> of={item().thinkingLevels} key={(level: string) => level}>
            {(level) => {
              const checked = () => effectiveThinkingLevel(owner.backend(), item()) === level();
              const label = () => effortLabel(level());
              return (
                <Button
                  disabled={pending()}
                  accessibilityLabel={tr('Use effort {level}', { level: label() })}
                  selected={checked()}
                  onPress={inputAction(
                    (request: EffortAction) => {
                      selectEffort(request);
                      if (closeAfter) drillView.set(null);
                    },
                    {
                      ...action(
                        withThinkingLevel(
                          selectionForChoice(owner.backend(), item()) ?? item().selection,
                          item().defaultThinkingLevel === level() ? null : level(),
                        ),
                      ),
                      level: level(),
                    },
                  )}
                  style={{
                    ...menuRowStyle(),
                    minHeight: rowHeight(),
                    height: rowHeight(),
                    paddingVertical: 0,
                    borderRadius: radius(8),
                  }}
                  focusVisibleStyle={menuRowHoverStyle()}
                  disabledStyle={saving() ? controlDisabledStyle : undefined}
                >
                  <Text
                    style={[
                      {
                        ...captionTextStyle,
                        fontWeight: checked() ? fontWeights.medium : fontWeights.regular,
                        color: C.text,
                        flex: 1,
                        minWidth: 0,
                      },
                      singleLineText,
                    ]}
                  >
                    {label()}
                  </Text>
                  <View
                    style={[
                      { width: 16, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
                      { pointerEvents: 'none' },
                    ]}
                  >
                    <If when={checked()}>
                      <Icon name="check" size={14} color={C.accentText} />
                    </If>
                  </View>
                </Button>
              );
            }}
          </Each>
          <If
            when={
              item().defaultThinkingLevel == null &&
              thinkingLevel(selectionForChoice(owner.backend(), item())) != null
            }
          >
            <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
            <Button
              disabled={pending()}
              accessibilityLabel={tr('Use provider settings')}
              onPress={inputAction(
                (request: SelectionAction) => {
                  resetEffort(request);
                  if (closeAfter) drillView.set(null);
                },
                action(
                  withThinkingLevel(
                    selectionForChoice(owner.backend(), item()) ?? item().selection,
                    null,
                  ),
                ),
              )}
              style={{
                ...menuRowStyle(),
                minHeight: rowHeight(),
                height: rowHeight(),
                paddingVertical: 0,
                borderRadius: radius(8),
              }}
              focusVisibleStyle={menuRowHoverStyle()}
              disabledStyle={saving() ? controlDisabledStyle : undefined}
            >
              <Text
                style={[
                  { ...captionTextStyle, color: C.secondary, flex: 1, minWidth: 0 },
                  singleLineText,
                ]}
              >
                {tr('Use provider settings')}
              </Text>
            </Button>
          </If>
        </View>
      )}
    </Each>
  );

  const renderSpeedItems = (closeAfter = false) => (
    <View>
      <Each
        of={[
          { value: '', title: tr('Default') },
          ...speeds().map((tier) => ({ value: tier.id, title: tier.name })),
        ]}
        key={(choice) => choice.value}
      >
        {(choice) => {
          const checked = () => (serviceTier(owner.backend()) ?? '') === choice().value;
          return (
            <Button
              disabled={pending()}
              selected={checked()}
              accessibilityLabel={choice().title}
              onPress={inputAction(
                (request: SelectionAction | null) => {
                  if (request) void submit(request);
                  if (closeAfter) drillView.set(null);
                },
                (() => {
                  const current = owner.backend();
                  return current?.kind === 'model'
                    ? action({ ...current, serviceTier: choice().value || null })
                    : null;
                })(),
              )}
              style={{
                ...menuRowStyle(),
                minHeight: rowHeight(),
                height: rowHeight(),
                paddingVertical: 0,
                borderRadius: radius(8),
              }}
              focusVisibleStyle={menuRowHoverStyle()}
              disabledStyle={saving() ? controlDisabledStyle : undefined}
            >
              <Text
                style={[
                  {
                    ...captionTextStyle,
                    fontWeight: checked() ? fontWeights.medium : fontWeights.regular,
                    color: C.text,
                    flex: 1,
                    minWidth: 0,
                  },
                  singleLineText,
                ]}
              >
                {choice().title}
              </Text>
              <View
                style={[
                  { width: 16, alignItems: 'center', justifyContent: 'center', flexShrink: 0 },
                  { pointerEvents: 'none' },
                ]}
              >
                <If when={checked()}>
                  <Icon name="check" size={14} color={C.accentText} />
                </If>
              </View>
            </Button>
          );
        }}
      </Each>
    </View>
  );

  const renderDrillBack = (title: string, icon?: JSX.Element) => (
    <>
      <Button
        accessibilityLabel={tr('Back')}
        onPress={() => drillView.set(null)}
        style={{
          ...menuRowStyle(),
          minHeight: rowHeight(),
          height: rowHeight(),
          paddingVertical: 0,
          borderRadius: radius(8),
        }}
        focusVisibleStyle={menuRowHoverStyle()}
      >
        <Icon name="back" size={14} color={C.muted} />
        <If when={Boolean(icon)}>{icon}</If>
        <Text
          style={[
            {
              ...captionTextStyle,
              fontWeight: fontWeights.medium,
              color: C.text,
              flex: 1,
              minWidth: 0,
            },
            singleLineText,
          ]}
        >
          {title}
        </Text>
      </Button>
      <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
    </>
  );

  const drilledGroup = () => {
    const view = drillView();
    if (!view || !view.startsWith('group:')) return null;
    const key = view.slice('group:'.length);
    return groups().find((group) => group.key === key) ?? null;
  };

  const effortValueText = () =>
    hasEffortControls()
      ? effortCaption(owner.backend(), owner.modelDetails()) || tr('Default')
      : tr('Unsupported');
  const speedValueText = () => speedCaption(owner.backend(), owner.modelDetails()) || tr('Default');

  return (
    <View style={{ minHeight: 0, flexShrink: 1 }}>
      <If when={!searching() && drillView() === 'effort'}>
        {renderDrillBack(tr('Reasoning effort'))}
        {renderEffortItems(true)}
      </If>
      <If when={!searching() && drillView() === 'speed'}>
        {renderDrillBack(tr('Speed'))}
        {renderSpeedItems(true)}
      </If>
      <Each<ModelSourceGroup>
        of={!searching() && drilledGroup() ? [drilledGroup()!] : []}
        key={(group) => group.key}
      >
        {(group) => (
          <>
            {renderDrillBack(group().title, <ModelSourceIcon choice={group().sample} size={15} />)}
            {renderGroupChoices(group)}
          </>
        )}
      </Each>
      <If
        when={
          searching() ||
          (drillView() !== 'effort' && drillView() !== 'speed' && drilledGroup() === null)
        }
      >
        <View
          onMouseEnter={() => cascadeOpen.set(null)}
          style={{
            ...menuRowStyle(),
            minHeight: rowHeight(),
            height: rowHeight(),
            paddingVertical: 0,
            gap: 8,
          }}
        >
          <Icon name="search" size={14} color={C.muted} />
          <Input
            onFocus={() => searchFocused.set(true)}
            onBlur={() => searchFocused.set(false)}
            autoFocus={platform.idiom !== 'phone' && platform.idiom !== 'pad'}
            accessibilityLabel={tr('Search models and sources')}
            value={query()}
            readonly={saving()}
            onChange={({ value: text }) => {
              batch(() => {
                query.set(text);
                cascadeOpen.set(null);
                drillView.set(null);
                selected.set(0);
                keyboardNav.set(false);
              });
              list?.scrollToIndex({ index: 0, animated: false });
              void loadModels(true);
            }}
            placeholder={tr('Search models and sources…')}
            style={{
              ...captionTextStyle,
              ...(platform.idiom === 'phone' || platform.idiom === 'pad'
                ? { fontSize: 16, lineHeight: 22 }
                : {}),
              flex: 1,
              minWidth: 0,
              color: C.text,
              placeholderColor: C.muted,
            }}
          />
          <SearchClearButton
            compact
            size={11}
            visible={query().length > 0}
            onPress={() => {
              batch(() => {
                query.set('');
                cascadeOpen.set(null);
                selected.set(0);
                keyboardNav.set(false);
              });
              list?.scrollToIndex({ index: 0, animated: false });
              void loadModels(true);
            }}
          />
        </View>
        <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
        <If when={searching() || groups().length === 1}>
          <If when={flatChoices().length > 0}>
            <List
              each={flatIds()}
              ref={(node) => {
                list = node;
              }}
              estimatedItemSize={rowHeight()}
              onLoadMore={() => {
                if (!error()) void loadModels();
              }}
              style={{
                height: Math.min(flatChoices().length, maxVisibleRows(7, 220)) * rowHeight(),
                minHeight: rowHeight(),
                maxHeight: maxVisibleRows(7, 220) * rowHeight(),
                flexShrink: 1,
              }}
            >
              {(id, idx) => (
                <Each<string> of={[id()]} key={(key: string) => key}>
                  {(key) => {
                    const initial = flatById().get(key());
                    if (!initial) return <View />;
                    return renderChoiceRow(() => flatById().get(key()) ?? initial, {
                      showSource: searching,
                      showIcon: searching,
                      keyboardIndex: idx,
                      onHoverRow: () => cascadeOpen.set(null),
                    });
                  }}
                </Each>
              )}
            </List>
          </If>
        </If>
        <If when={!searching() && groups().length > 1}>
          <Scroll
            style={{
              maxHeight: maxVisibleRows(7, 220) * rowHeight(),
              flexShrink: 1,
            }}
          >
            <View>
              <Each<ModelSourceGroup> of={groups()} key={(group) => group.key}>
                {(item, idx) => {
                  const group = () => item();
                  const subKey = () => `group:${group().key}`;
                  const isOpen = () => cascadeOpen() === subKey();
                  const highlighted = () =>
                    keyboardNav() && navEntries()[index()]?.key === subKey();
                  const containsActive = () =>
                    group().choices.some(
                      (choice) => selectionForChoice(owner.backend(), choice) !== null,
                    );
                  const triggerRow = () => (
                    <Button
                      accessibilityLabel={group().title}
                      disabled={pending()}
                      onMouseEnter={() => {
                        keyboardNav.set(false);
                        selected.set(idx());
                        if (useCascade()) cascadeOpen.set(subKey());
                      }}
                      onPress={() => {
                        if (useCascade()) {
                          cascadeOpen.set(isOpen() ? null : subKey());
                        } else {
                          drillView.set(subKey());
                        }
                      }}
                      style={{
                        ...menuRowStyle(),
                        minHeight: rowHeight(),
                        height: rowHeight(),
                        paddingVertical: 0,
                        borderRadius: radius(8),
                        backgroundColor:
                          isOpen() || highlighted() ? stateLayer('hover') : undefined,
                      }}
                      focusVisibleStyle={menuRowHoverStyle()}
                      disabledStyle={saving() ? controlDisabledStyle : undefined}
                    >
                      <ModelSourceIcon choice={group().sample} size={15} />
                      <Text
                        style={[
                          {
                            ...captionTextStyle,
                            fontWeight: containsActive() ? fontWeights.medium : fontWeights.regular,
                            color: C.text,
                            flex: 1,
                            minWidth: 0,
                          },
                          singleLineText,
                        ]}
                      >
                        {group().title}
                      </Text>
                      <Text style={metaTextStyle()}>{String(group().choices.length)}</Text>
                      <Icon name="right" size={13} color={C.muted} />
                    </Button>
                  );
                  return (
                    <If
                      when={group().choices.length > 1}
                      else={renderChoiceRow(() => group().choices[0]!, {
                        showSource: () => true,
                        showIcon: () => true,
                        keyboardIndex: idx,
                        onHoverRow: () => cascadeOpen.set(null),
                      })}
                    >
                      <If when={useCascade()} else={triggerRow()}>
                        <Popover
                          open={isOpen()}
                          onOpenChange={({ open: next, reason }) => {
                            if (!next && reason === 'cancel' && isOpen()) cascadeOpen.set(null);
                          }}
                          closeOnPressOutside={false}
                          placement="right"
                          align="start"
                          offset={8}
                          margin={8}
                          {...dropdownMotionProps('right', 'start')}
                          popupStyle={{
                            ...floatingStyle(),
                            width: Math.min(256, Math.max(0, windowSize().width - 16)),
                            maxHeight: Math.min(320, Math.max(0, windowSize().height - 16)),
                          }}
                          trigger={triggerRow()}
                        >
                          {renderGroupChoices(group)}
                        </Popover>
                      </If>
                    </If>
                  );
                }}
              </Each>
            </View>
          </Scroll>
        </If>
        <If
          when={
            (loading() || refreshing() || page() === null) && !error() && choices().length === 0
          }
        >
          <Text style={noteStyle()}>{tr('Loading…')}</Text>
        </If>
        <If
          when={
            page() !== null && !loading() && !refreshing() && !error() && choices().length === 0
          }
        >
          <Text style={noteStyle()}>{tr('No models match this search.')}</Text>
        </If>
        <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
        <View accessibilityLabel={tr('Choose reasoning effort')}>
          {(() => {
            const isOpen = () => cascadeOpen() === 'effort';
            const effortRow = () => (
              <Button
                accessibilityLabel={tr('Reasoning effort')}
                disabled={pending() || !hasEffortControls()}
                onMouseEnter={() => {
                  keyboardNav.set(false);
                  if (useCascade() && hasEffortControls()) cascadeOpen.set('effort');
                  else if (useCascade()) cascadeOpen.set(null);
                }}
                onPress={() => {
                  if (!hasEffortControls()) return;
                  if (useCascade()) cascadeOpen.set(isOpen() ? null : 'effort');
                  else drillView.set('effort');
                }}
                style={{
                  ...menuRowStyle(),
                  minHeight: rowHeight(),
                  height: rowHeight(),
                  paddingVertical: 0,
                  borderRadius: radius(8),
                  backgroundColor: isOpen() ? stateLayer('hover') : undefined,
                }}
                focusVisibleStyle={menuRowHoverStyle()}
                disabledStyle={controlDisabledStyle}
              >
                <Icon name="thinking" size={15} color={C.secondary} />
                <Text
                  style={[
                    { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                    singleLineText,
                  ]}
                >
                  {tr('Reasoning effort')}
                </Text>
                <Text style={[metaTextStyle(), singleLineText]}>{effortValueText()}</Text>
                <If when={hasEffortControls()}>
                  <Icon name="right" size={13} color={C.muted} />
                </If>
              </Button>
            );
            return (
              <If when={useCascade() && hasEffortControls()} else={effortRow()}>
                <Popover
                  open={isOpen()}
                  onOpenChange={({ open: next, reason }) => {
                    if (!next && reason === 'cancel' && isOpen()) cascadeOpen.set(null);
                  }}
                  closeOnPressOutside={false}
                  placement="right"
                  align="end"
                  offset={8}
                  margin={8}
                  {...dropdownMotionProps('right', 'end')}
                  popupStyle={{
                    ...floatingStyle(),
                    width: Math.min(204, Math.max(0, windowSize().width - 16)),
                    maxHeight: Math.min(320, Math.max(0, windowSize().height - 16)),
                  }}
                  trigger={effortRow()}
                >
                  {renderEffortItems(false)}
                </Popover>
              </If>
            );
          })()}
        </View>
        <If when={speeds().length > 0}>
          {(() => {
            const isOpen = () => cascadeOpen() === 'speed';
            const speedRow = () => (
              <Button
                accessibilityLabel={tr('Speed')}
                disabled={pending()}
                onMouseEnter={() => {
                  keyboardNav.set(false);
                  if (useCascade()) cascadeOpen.set('speed');
                }}
                onPress={() => {
                  if (useCascade()) cascadeOpen.set(isOpen() ? null : 'speed');
                  else drillView.set('speed');
                }}
                style={{
                  ...menuRowStyle(),
                  minHeight: rowHeight(),
                  height: rowHeight(),
                  paddingVertical: 0,
                  borderRadius: radius(8),
                  backgroundColor: isOpen() ? stateLayer('hover') : undefined,
                }}
                focusVisibleStyle={menuRowHoverStyle()}
                disabledStyle={saving() ? controlDisabledStyle : undefined}
              >
                <Text
                  style={[
                    { ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 },
                    singleLineText,
                  ]}
                >
                  {tr('Speed')}
                </Text>
                <Text style={[metaTextStyle(), singleLineText]}>{speedValueText()}</Text>
                <Icon name="right" size={13} color={C.muted} />
              </Button>
            );
            return (
              <If when={useCascade()} else={speedRow()}>
                <Popover
                  open={isOpen()}
                  onOpenChange={({ open: next, reason }) => {
                    if (!next && reason === 'cancel' && isOpen()) cascadeOpen.set(null);
                  }}
                  closeOnPressOutside={false}
                  placement="right"
                  align="end"
                  offset={8}
                  margin={8}
                  {...dropdownMotionProps('right', 'end')}
                  popupStyle={{
                    ...floatingStyle(),
                    width: Math.min(196, Math.max(0, windowSize().width - 16)),
                    maxHeight: Math.min(260, Math.max(0, windowSize().height - 16)),
                  }}
                  trigger={speedRow()}
                >
                  {renderSpeedItems(false)}
                </Popover>
              </If>
            );
          })()}
        </If>
        <View style={[hairlineSeparatorStyle(), { pointerEvents: 'none' }]} />
        <Button
          disabled={pending()}
          accessibilityLabel={tr('Manage models')}
          onMouseEnter={() => cascadeOpen.set(null)}
          onPress={inputAction(props.manage, null)}
          style={{
            ...menuRowStyle(),
            minHeight: rowHeight(),
            height: rowHeight(),
            paddingVertical: 0,
            borderRadius: radius(8),
          }}
          focusVisibleStyle={menuRowHoverStyle()}
          disabledStyle={saving() ? controlDisabledStyle : undefined}
        >
          <Icon name="settings" size={15} color={C.secondary} />
          <Text
            style={[{ ...captionTextStyle, color: C.text, flex: 1, minWidth: 0 }, singleLineText]}
          >
            {tr('Manage models…')}
          </Text>
        </Button>
      </If>
      <If when={owner.backend() !== null && owner.modelDetails().kind === 'unavailable'}>
        <Text style={noteStyle()}>
          {tr('The saved model policy is unavailable. Its selection is preserved.')}
        </Text>
        <Button
          disabled={pending()}
          onPress={retryPolicy}
          accessibilityLabel={tr('Retry model policy')}
          style={menuRowStyle()}
          focusVisibleStyle={menuRowHoverStyle()}
          disabledStyle={saving() ? controlDisabledStyle : undefined}
        >
          <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
        </Button>
      </If>
      <If when={error()}>
        <Scroll
          accessibilityLabel={tr('Model selection error')}
          style={{ minHeight: 16, flexShrink: 1 }}
        >
          <Text style={[{ ...noteStyle(), color: C.danger }, { userSelect: 'text' }]}>
            {error()}
          </Text>
        </Scroll>
        <Button
          disabled={pending()}
          onPress={retryCatalog}
          accessibilityLabel={tr('Retry model catalog')}
          style={menuRowStyle()}
          focusVisibleStyle={menuRowHoverStyle()}
          disabledStyle={saving() ? controlDisabledStyle : undefined}
        >
          <Text style={{ ...captionTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
        </Button>
      </If>
      <If when={saving()}>
        <Text style={noteStyle()}>{tr('Saving selection…')}</Text>
      </If>
    </View>
  );
}
