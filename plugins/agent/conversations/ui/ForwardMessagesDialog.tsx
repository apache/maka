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

import { cleanup, computed, effect, Scroll, signal, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import type {
  AgentSession,
  AgentSessionListScope,
  AgentSessionPage,
} from '../../../../packages/plugin-sdk/src/index.js';
import { draftWriteQueue } from '../../../../products/maka/workbench/app/draftWriteQueue';
import { ForwardedMessagesButton } from '../../../../products/maka/workbench/app/ForwardedMessages';
import { loadDraft, saveDraft, useHost } from '../../../../products/maka/workbench/app/host';
import { forwardQuoteToUnmountedSession } from './draftReload';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { readOriginal } from '../../../../products/maka/workbench/app/MessageCopy';
import {
  MessageSelectionBar,
  type MessageBatchExportController,
} from '../../../../products/maka/workbench/app/MessageSelectionBar';
import { LoadingIndicator } from '../../../../products/maka/workbench/app/Loading';
import { tr } from '../../../../products/maka/workbench/app/locale';
import {
  DialogClose,
  DialogHeader,
  ModalDialog,
} from '../../../../products/maka/workbench/app/ModalDialog';
import { pathBasename } from '../../../../products/maka/workbench/app/pathUtils';
import {
  createText,
  errorText,
  message,
  UiError,
} from '../../../../products/maka/workbench/app/text';
import {
  Button,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  FONT_SIZES,
  resolveDisabledStyle,
  resolveFieldBoxStyle,
  resolveFocusRingStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSurfaceStatusForeground,
  resolveThemeNominalRadius,
  Select,
  Tooltip,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  prepareForward,
  type ForwardQuote,
  type ForwardDestinations,
  type ForwardSession,
  type ForwardWorkspace,
  type SelectedItem,
} from './forwardMessages';
import { draftQuoteLimit, restoredDraftQuotes } from './sendReceipt';

export function ConversationSelectionBar(props: {
  controller: MessageBatchExportController;
  enabled: boolean;
  sessionId: string;
  title(): string | null;
  through(): number;
  collect(ids: ReadonlySet<string>): readonly SelectedItem[];
  destinations: ForwardDestinations;
}) {
  const host = useHost();
  const selection = props.controller.selection;
  const forwarding = signal<ReadonlySet<string> | null>(null);
  const open = () => forwarding.set(selection.selectedIds());
  const close = () => forwarding.set(null);
  const current = () => props.enabled && forwarding() === selection.selectedIds();
  const prepare = (active: () => boolean) => {
    const ids = selection.selectedIds();
    return prepareForward(
      props.collect(ids),
      ids.size,
      {
        sessionId: props.sessionId,
        sessionName: props.title() || tr('Untitled conversation'),
        through: props.through(),
        capturedAt: Date.now(),
        user: tr('You'),
        assistant: tr('Assistant'),
        countLabel: tr('messageExport.cardMessageCount', { count: ids.size }),
      },
      (original, preview) => readOriginal(host, original, active, preview),
      active,
    );
  };
  return (
    <>
      <MessageSelectionBar
        controller={props.controller}
        onForward={props.enabled ? open : undefined}
      />
      <If when={current()}>
        <ForwardMessagesDialog
          sourceId={props.sessionId}
          destinations={props.destinations}
          prepare={prepare}
          close={close}
          complete={() => {
            if (current()) selection.exit();
            close();
          }}
        />
      </If>
    </>
  );
}

type Destination = ForwardSession | { kind: 'new'; workspace: ForwardWorkspace };

function ForwardMessagesDialog(props: {
  sourceId: string;
  destinations: ForwardDestinations;
  prepare(current: () => boolean): ReturnType<typeof prepareForward>;
  close(): void;
  complete(): void;
}) {
  const host = useHost();
  const card = signal<ForwardQuote | null>(null);
  const saving = signal<Destination | null>(null);
  const retrySession = signal<ForwardSession | null>(null);
  const error = createText();
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const close = () => {
    if (!saving()) props.close();
  };
  const load = async () => {
    try {
      const result = await props.prepare(() => alive);
      if (!alive || result.kind === 'cancelled') return;
      if (result.kind === 'failed') {
        error.set(message(result.reason));
        return;
      }
      card.set(result.quote);
    } catch (reason) {
      if (!alive) return;
      const fallback = 'Could not quote the message.';
      error.set(errorText(reason, fallback) || message(fallback));
    }
  };
  void load();

  const allowed = (session: ForwardSession) =>
    session.kind === 'agent' &&
    !session.archived &&
    session.id !== props.sourceId &&
    session.id !== props.destinations.bakaSession();

  const save = async (id: string, quote: ForwardQuote) => {
    const owner = props.destinations.target(id);
    if (owner === 'busy') throw new UiError('This conversation action is no longer current.');
    if (owner) return owner.forwardDraftQuotes(quote);

    const status = await host.query('agent', 'sessionRead', { sessionId: id, view: 'status_only' });
    if (!alive || !('session' in status) || !allowed(status.session))
      throw new UiError('This conversation action is no longer current.');
    if (!(await host.query('agent', 'sessionWorkspaceAvailable', { sessionId: id })))
      throw new UiError('The workspace for this task is unavailable.');
    const client = host.session(id);
    const result = await forwardQuoteToUnmountedSession({
      queue: draftWriteQueue,
      scope: host,
      sessionId: id,
      quote,
      loadFromHost: () => loadDraft(client),
      saveToHost: (revision, edit) => saveDraft(client, revision, edit),
      stillUnmounted: () => alive && props.destinations.target(id) === null,
    });
    if (result === 'stale') throw new UiError('This conversation action is no longer current.');
    return result;
  };

  const submit = async (destination: Destination) => {
    const quote = card();
    if (!alive || !quote || saving()) return;
    saving.set(destination);
    error.set('');
    let target: ForwardSession | undefined;
    try {
      target =
        destination.kind === 'new'
          ? await props.destinations.create(destination.workspace, () => alive)
          : destination;
      if (!alive) return;
      if (!allowed(target)) throw new UiError('This conversation action is no longer current.');
      const result = await save(target.id, quote);
      if (!alive) return;
      if (result !== 'saved') {
        if (destination.kind === 'new') retrySession.set(target);
        error.set(
          message(
            result === 'full'
              ? 'Too many quotes'
              : 'Forwarded messages exceed the draft limit. Remove a card or select fewer messages.',
          ),
        );
        saving.set(null);
        return;
      }
      const destinations = props.destinations;
      const owner = destinations.target(target.id);
      props.complete();
      if (owner === null) destinations.open(target.id);
      else if (owner !== 'busy') owner.focus();
    } catch (reason) {
      if (!alive) return;
      const fallback = target ? 'Could not save the draft.' : 'Could not open the conversation.';
      error.set(errorText(reason, fallback) || message(fallback));
      if (destination.kind === 'new' && target) retrySession.set(target);
      saving.set(null);
    }
  };

  const theme = () => useResolvedTheme();
  return (
    <ModalDialog
      size="form"
      dismissOnBackdrop
      onCancel={close}
      accessibilityLabel={tr('Forward to conversation')}
    >
      <DialogHeader
        title={tr('Forward to conversation')}
        trailing={<DialogClose onPress={close} disabled={!!saving()} />}
      />
      <If when={!card() && !error()}>
        <LoadingIndicator label={tr('Reading original message…')} />
      </If>
      <If when={card()}>
        <ForwardedMessagesButton card={card()!.transcript} preview disabled={!!saving()} />
        <If when={!retrySession()}>
          <ForwardSessionPicker
            sourceId={props.sourceId}
            destinations={props.destinations}
            allowed={allowed}
            saving={saving}
            submit={submit}
          />
        </If>
      </If>
      <If when={error()}>
        <Text
          style={{
            fontSize: FONT_SIZES.body,
            lineHeight: theme().terminal ? 16 : 22,
            color: resolveSurfaceStatusForeground(theme(), 'modal', 'danger'),
          }}
        >
          {error()}
        </Text>
      </If>
      <If when={retrySession()}>
        <Button
          emphasis="default"
          surface="sheet"
          label={tr('Retry')}
          loading={!!saving()}
          onPress={() => void submit(retrySession()!)}
        />
      </If>
    </ModalDialog>
  );
}

function ForwardSessionPicker(props: {
  sourceId: string;
  destinations: ForwardDestinations;
  allowed(session: AgentSession): boolean;
  saving(): Destination | null;
  submit(destination: Destination): void;
}) {
  const host = useHost();
  const project = signal('all');
  const projectMenu = signal(false);
  const creating = () => props.saving()?.kind === 'new';
  const savingTo = (id: string) => {
    const target = props.saving();
    return target?.kind === 'agent' && target.id === id;
  };
  const query = signal('');
  const projects = computed(() => props.destinations.projects().filter((item) => !item.archived));
  const choices = computed(() => [
    { value: 'all', title: tr('All projects') },
    { value: 'workspace', title: tr('Current workspace') },
    ...projects().map((item) => ({
      value: item.reference.id,
      title: item.name,
    })),
  ]);
  const page = signal<AgentSessionPage | null>(null);
  const loading = signal(false);
  const error = createText();
  let request = 0;
  const read = async (previous: AgentSessionPage | null) => {
    const ticket = ++request;
    loading.set(true);
    error.set('');
    const id = project();
    const scope: AgentSessionListScope =
      id === 'all'
        ? { kind: 'all' }
        : id === 'workspace'
          ? { kind: 'workspace', sessionId: props.sourceId }
          : { kind: 'project', projectId: id };
    try {
      const next = await host.query('agent', 'list', {
        kind: 'agent',
        filter: 'all',
        includeArchived: false,
        scope,
        titleQuery: query().trim(),
        position: previous?.after
          ? { kind: 'after', revision: previous.revision, cursor: previous.after }
          : { kind: 'start' },
      });
      if (request !== ticket) return;
      if (previous && (next.revision !== previous.revision || next.after === previous.after))
        throw new UiError('The conversation list changed. Refresh to continue.');
      page.set(previous ? { ...next, sessions: [...previous.sessions, ...next.sessions] } : next);
    } catch (reason) {
      if (request === ticket) {
        const fallback = 'Could not load conversations.';
        error.set(errorText(reason, fallback) || message(fallback));
      }
    } finally {
      if (request === ticket) loading.set(false);
    }
  };
  effect(() => {
    project();
    const search = query().trim();
    page.set(null);
    error.set('');
    loading.set(true);
    const timer = search ? setTimeout(() => void read(null), 180) : undefined;
    if (!search) void read(null);
    cleanup(() => {
      request++;
      if (timer !== undefined) clearTimeout(timer);
    });
  });
  const targets = computed(() =>
    (page()?.sessions ?? []).filter(
      (session) =>
        props.allowed(session) &&
        (savingTo(session.id) || props.destinations.target(session.id) !== 'busy'),
    ),
  );
  const title = (target: AgentSession) => target.title || tr('Untitled conversation');
  const names = computed(() => {
    const counts = new Map<string, number>();
    for (const target of targets()) counts.set(title(target), (counts.get(title(target)) ?? 0) + 1);
    return counts;
  });
  const label = (target: AgentSession) =>
    (names().get(title(target)) ?? 0) > 1
      ? `${title(target)} · ${target.id.slice(-6)}`
      : title(target);
  const projectsById = computed(() => new Map(projects().map((item) => [item.reference.id, item])));
  const workspace = computed<ForwardWorkspace | null>(() => {
    if (project() === 'workspace') return { kind: 'session', sessionId: props.sourceId };
    const selected = projectsById().get(project());
    return selected?.available && selected.path
      ? { kind: 'project', projectId: selected.reference.id, path: selected.path }
      : null;
  });
  const scopeTitle = () =>
    choices().find((item) => item.value === project())?.title ?? tr('Project');
  const createLabel = () =>
    project() === 'all'
      ? tr('New conversation')
      : tr('New conversation in {name}', { name: scopeTitle() });
  const unavailable = () => project() !== 'all' && !workspace();
  const start = () => {
    if (project() === 'all') {
      projectMenu.set(true);
      return;
    }
    const selected = workspace();
    if (selected) props.submit({ kind: 'new', workspace: selected });
  };
  const detail = (target: AgentSession) => {
    const backend = target.backend;
    const model = backend?.kind === 'model' ? backend.modelId : backend?.selection.settings.model;
    return [
      projectsById().get(target.workspace.projectId ?? '')?.name ??
        pathBasename(target.workspace.path),
      model,
    ]
      .filter(Boolean)
      .join(' · ');
  };
  const theme = () => useResolvedTheme();
  const r = (nominal: number) =>
    theme().terminal ? 0 : resolveThemeNominalRadius(theme(), nominal);
  const bodyStyle = () => ({
    fontSize: FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : 22,
  });
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const checkAccentFg = () => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.floating.states.hover, bg);
    return resolveReadableToneAcross(t.colors.accentText, [bg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const plusAccentFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.accentText, [t.surfaces.group.background], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const modalRowBgs = () => {
    const t = theme();
    const bg = t.surfaces.modal.background;
    return [
      bg,
      resolveOpaqueLayer(t.surfaces.modal.states.hover, bg),
      resolveOpaqueLayer(t.surfaces.modal.states.press, bg),
    ];
  };
  const modalRowMutedFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.muted, modalRowBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const modalRowSecondaryFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.secondary, modalRowBgs(), {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const fieldTriggerSecondaryFg = () => {
    const t = theme();
    const bg = t.colors.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.modal.states.hover, bg);
    return resolveReadableToneAcross(t.colors.secondary, [bg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const fieldTriggerMutedFg = () => {
    const t = theme();
    const bg = t.colors.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.modal.states.hover, bg);
    return resolveReadableToneAcross(t.colors.muted, [bg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const floatingItemMutedFg = () => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.floating.states.hover, bg);
    return resolveReadableToneAcross(t.surfaces.floating.foregrounds.muted, [bg, hoverBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const groupIconSecondaryFg = () => {
    const t = theme();
    return resolveReadableToneAcross(t.colors.secondary, [t.surfaces.group.background], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  return (
    <>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <Select
          accessibilityLabel={tr('Project')}
          value={project()}
          options={choices().map((choice) => ({ value: choice.value, label: choice.title }))}
          open={projectMenu()}
          onOpenChange={({ open }) => projectMenu.set(open)}
          disabled={!!props.saving()}
          style={{ maxWidth: '48%', minWidth: 0 }}
          offset={4}
          {...dropdownMotionConfig(theme(), 'bottom', 'start')}
          popupStyle={{ ...floatingSurfaceStyle(theme()), width: 284, maxHeight: 300, padding: 4 }}
          onChange={(value) => {
            if (value) project.set(value);
          }}
          trigger={
            <View
              style={{
                ...resolveMenuRowStyle(theme()),
                ...resolveFieldBoxStyle(theme()),
                height: 34,
                borderRadius: r(9),
                paddingHorizontal: 10,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.modal.states.hover }}
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="folder" size={15} color={fieldTriggerSecondaryFg()} />
              <Text
                style={{
                  ...captionStyle(),
                  color: theme().colors.text,
                  flexShrink: 1,
                  numberOfLines: 1,
                  textOverflow: 'ellipsis',
                }}
              >
                {scopeTitle()}
              </Text>
              <Icon name="down" size={14} color={fieldTriggerMutedFg()} />
            </View>
          }
          itemClass={`rounded-lg focus:bg-[${theme().surfaces.floating.states.hover}]`}
          renderItem={(item) => (
            <View style={resolveMenuRowStyle(theme())}>
              <View style={{ flex: 1, minWidth: 0 }}>
                <Text
                  style={{
                    ...bodyStyle(),
                    color: theme().surfaces.floating.foregrounds.text,
                    numberOfLines: 1,
                    textOverflow: 'ellipsis',
                  }}
                >
                  {item.title}
                </Text>
                <If when={projectsById().get(item.value)?.path}>
                  <Text
                    style={{
                      ...captionStyle(),
                      color: floatingItemMutedFg(),
                      numberOfLines: 1,
                      textOverflow: 'ellipsis-middle',
                    }}
                  >
                    {projectsById().get(item.value)?.path}
                  </Text>
                </If>
              </View>
              <If when={item.value === project()}>
                <Icon name="check" color={checkAccentFg()} size={14} />
              </If>
            </View>
          )}
        />
        <Input
          accessibilityLabel={tr('Search sessions…')}
          placeholder={tr('Search sessions…')}
          value={query()}
          disabled={!!props.saving()}
          onChange={({ value }) => query.set(value)}
          autoCorrect={false}
          autoCapitalize="none"
          style={{
            ...resolveFieldBoxStyle(theme()),
            ...bodyStyle(),
            color: theme().colors.text,
            flex: 1,
            minWidth: 0,
            height: 34,
            borderRadius: r(9),
            paddingHorizontal: 10,
          }}
          focusStyle={{ borderColor: theme().colors.accent }}
        />
      </View>
      <Scroll style={{ maxHeight: 320, minHeight: 0, flexShrink: 1 }}>
        <View style={{ gap: 2 }}>
          <Button
            emphasis="quiet"
            surface="sheet"
            accessibilityLabel={createLabel()}
            accessibilityState={{ busy: creating() }}
            disabled={!!props.saving() || unavailable()}
            disabledStyle={resolveDisabledStyle(theme())}
            onPress={start}
            style={{ ...resolveMenuRowStyle(theme()), gap: 10, paddingVertical: 9 }}
          >
            <View
              style={{
                padding: 8,
                backgroundColor: theme().surfaces.group.background,
                borderRadius: r(9),
              }}
            >
              <Icon name="plus" size={17} color={plusAccentFg()} />
            </View>
            <Text
              style={{
                ...bodyStyle(),
                color: theme().colors.text,
                flex: 1,
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {createLabel()}
            </Text>
            <If
              when={creating()}
              else={
                <>
                  <Text
                    style={{ ...captionStyle(), color: modalRowSecondaryFg(), maxWidth: '40%' }}
                  >
                    {project() === 'all' ? tr('Choose project…') : tr('Add to draft')}
                  </Text>
                  <Icon name="right" size={14} color={modalRowMutedFg()} />
                </>
              }
            >
              <LoadingIndicator />
            </If>
          </Button>
          <If when={targets().length > 0}>
            <View
              style={{
                height: 1,
                backgroundColor: theme().colors.lineSoft,
                marginVertical: 6,
                marginHorizontal: 8,
              }}
            />
          </If>
          <If when={unavailable()}>
            <Text style={{ ...captionStyle(), color: theme().colors.secondary, padding: 10 }}>
              {tr('The selected workspace is unavailable. Choose another folder.')}
            </Text>
          </If>
          <If
            when={
              query().trim() && !loading() && !error() && targets().length === 0 && !page()?.after
            }
          >
            <Text style={{ ...bodyStyle(), color: theme().colors.secondary, padding: 10 }}>
              {tr('No matching conversations')}
            </Text>
          </If>
          <Each of={targets()} key={(target) => target.id}>
            {(target) => {
              const clipped = signal(false);
              return (
                <Button
                  emphasis="quiet"
                  surface="sheet"
                  accessibilityLabel={`${tr('Add to draft')} · ${label(target())}`}
                  accessibilityState={{ busy: savingTo(target().id) }}
                  tooltip={<Tooltip content={clipped() ? label(target()) : undefined} />}
                  disabled={!!props.saving()}
                  onPress={() => props.submit(target())}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 10,
                    paddingHorizontal: 8,
                    paddingVertical: 9,
                    borderRadius: r(10),
                  }}
                >
                  <View
                    style={{
                      padding: 8,
                      backgroundColor: theme().surfaces.group.background,
                      borderRadius: r(9),
                    }}
                  >
                    <Icon name="conversation" size={17} color={groupIconSecondaryFg()} />
                  </View>
                  <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                    <Text
                      onTextLayout={({ lines }) => {
                        const shown = lines
                          .map((line) => line.text)
                          .join('')
                          .replace(/\s/g, '');
                        clipped.set(
                          lines.length > 2 ||
                            shown.length < label(target()).replace(/\s/g, '').length,
                        );
                      }}
                      style={{
                        ...bodyStyle(),
                        color: theme().colors.text,
                        numberOfLines: 2,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {label(target())}
                    </Text>
                    <If when={detail(target())}>
                      <Text
                        style={{
                          ...captionStyle(),
                          color: modalRowMutedFg(),
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {detail(target())}
                      </Text>
                    </If>
                  </View>
                  <If when={savingTo(target().id)}>
                    <LoadingIndicator />
                  </If>
                  <If when={!savingTo(target().id)}>
                    <Icon name="right" size={14} color={modalRowMutedFg()} />
                  </If>
                </Button>
              );
            }}
          </Each>
          <If when={loading()}>
            <LoadingIndicator label={tr('Loading…')} />
          </If>
          <If when={error()}>
            <Text
              style={{
                ...captionStyle(),
                color: resolveSurfaceStatusForeground(theme(), 'modal', 'danger'),
              }}
            >
              {error()}
            </Text>
            <Button
              emphasis="default"
              surface="sheet"
              label={tr('Retry')}
              disabled={!!props.saving()}
              onPress={() => void read(null)}
            />
          </If>
          <If when={page()?.after && !loading() && !error()}>
            <Button
              emphasis="default"
              surface="sheet"
              label={tr('Load more conversations')}
              disabled={!!props.saving()}
              onPress={() => void read(page())}
            />
          </If>
        </View>
      </Scroll>
    </>
  );
}
