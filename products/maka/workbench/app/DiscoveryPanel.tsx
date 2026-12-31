/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */
import { BrandIcon } from './BrandIcon';
import {
  type JSX,
  cleanup,
  computed,
  effect,
  keymap,
  platform,
  signal,
  Text,
  View,
  Scroll,
  inputAction,
  windowSize,
} from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import type {
  AgentScheduledDetail,
  AgentScheduledSummary,
  DiscoveryToolGroup,
  IntervalCadence,
  ModelSelection,
  ThinkingLevel,
  SettingsModelChoice,
} from '../../../../packages/plugin-sdk/src/index.js';
import { appUpdater } from './appUpdater';
import type { Host } from './host';
import { currentLocale, tr, type MessageKey } from './locale';
import { createText, errorText, UiError, renderText, message } from './text';
import {
  approvedDiscoveryNames,
  selectedDiscoveryTools,
  type DiscoveryToolPreview,
  type DiscoveryToolSelection,
  discoveryCadence,
  discoveryInput,
  discoveryIntervalError,
  discoveryTasks,
  discoveryWorkerTools,
  discoveryOutcome,
  isDiscoveryPlanEditable,
  isNonNativeDiscoveryBackend,
  pickFallbackNativeModel,
  type DiscoveryApproval,
  type DiscoveryWorkerTools,
} from './discoveryCore';
import {
  DiscoveryToolPicker,
  discoverySelectionLabel,
  discoveryExternalToolNotice,
} from './DiscoveryToolPicker';
import { Icon } from './Icon';
import { SettingsEditor } from './SettingsField';
import {
  SettingsButton,
  SettingsInlineInput,
  settingsSegmentStyle,
  SettingsSelect,
  SettingsSwitchControl,
} from './SettingsPage';
import { formatScheduleCaption } from './Automations';
import { localTimeZone } from './automationsCore';
import {
  DialogClose,
  DialogFooter,
  DialogHeader,
  hasOpenModalSurface,
  ModalDialog,
} from './ModalDialog';
import { type BackendIdentity, nativeModelSelection } from './modelSelection';
import { COMPACT_HEADER_BUTTON_RADIUS, COMPACT_HEADER_BUTTON_SIZE } from './chrome';
import { CARD_GAP } from './sideCardLayout';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator } from './Loading';
import { readSettingsModels } from './settings';
import { accessLabel } from './SessionPermissionsSelect';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  SegmentedControl,
  dropdownMotionConfig,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveHeaderControlStyle,
  resolveInteractiveSurfaceTextColors,
  resolveMenuRowStyle,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { useBakaNavigation } from './bakaNavigation';

function resolveCodeTextStyle(theme: ResolvedTheme) {
  return {
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
}
import { sameValue } from '../../../../plugins/shared/value';
import { settingsValue } from './settingsOperations';

type Props = {
  host: Host;
  sessionId: string;
  selection(): Promise<{ model: ModelSelection; thinkingLevel: ThinkingLevel | null } | null>;
  openWorker(id: string): void;
  chooseModel(): void;
};

type WorkspaceProps = Omit<Props, 'selection'> & {
  close(): void;
  attach(leave?: (proceed?: () => void) => boolean): void;
  header(action: JSX.Element): JSX.Element;
};

const formRow = {
  flexDirection: 'row',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: 12,
} as const;
const formDivider = () => {
  const theme = useResolvedTheme();
  return {
    borderTopWidth: 1,
    borderTopColor: theme.colors.lineSoft,
    paddingTop: 14,
    gap: 8,
  };
};
const formLabel = () => {
  const theme = useResolvedTheme();
  return { ...resolveReadingTextStyle(theme), color: theme.colors.text, flexShrink: 1 };
};

type DiscoveryModelDisplay = Pick<
  SettingsModelChoice,
  'selection' | 'providerId' | 'label' | 'connectionName'
>;

const discoveryModelKey = (model: ModelSelection) =>
  JSON.stringify([model.hostRootId ?? null, model.connectionId, model.modelId]);

function DiscoveryModelField(props: {
  host: Host;
  model: ModelSelection | null;
  verified: DiscoveryModelDisplay | null;
  nativeFallbackNotice?: boolean;
  disabled: boolean;
  change(choice: SettingsModelChoice): void;
  configure(): void;
}) {
  const theme = () => useResolvedTheme();
  const choices = signal<SettingsModelChoice[]>([]);
  const loading = signal(true),
    failure = signal('');
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const load = async () => {
    loading.set(true);
    failure.set('');
    try {
      const result = await readSettingsModels(props.host, () => alive);
      if (alive && result) choices.set(result.choices);
    } catch (reason) {
      if (alive) failure.set(renderText(errorText(reason, 'Could not load models.')));
    } finally {
      if (alive) loading.set(false);
    }
  };
  void load();
  const byKey = computed(
    () => new Map(choices().map((choice) => [discoveryModelKey(choice.selection), choice])),
  );
  const key = () => (props.model ? discoveryModelKey(props.model) : null);
  const current = () =>
    props.verified && discoveryModelKey(props.verified.selection) === key()
      ? props.verified
      : byKey().get(key() ?? '');
  return (
    <View style={{ gap: 2 }}>
      <SettingsSelect
        flush
        label={tr('Discovery model')}
        preview={
          <If when={current()}>{(item) => <BrandIcon id={item().providerId ?? ''} size={16} />}</If>
        }
        choicePreview={(value) => <BrandIcon id={byKey().get(value)?.providerId ?? ''} size={16} />}
        value={key()}
        choices={choices().map((choice) => ({
          value: discoveryModelKey(choice.selection),
          title: choice.label,
          group: choice.connectionName,
        }))}
        placeholder={
          current()?.label ??
          (loading()
            ? tr('Loading…')
            : props.model
              ? tr('{model} · Unavailable', { model: props.model.modelId })
              : tr('Choose a model'))
        }
        change={(value) => {
          const choice = byKey().get(value);
          if (choice) props.change(choice);
        }}
        disabled={props.disabled || !choices().length}
      />
      <If when={current()}>
        {(choice) => (
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: theme().colors.muted,
              textAlign: 'right',
            }}
          >
            {choice().connectionName}
          </Text>
        )}
      </If>
      <If when={props.nativeFallbackNotice}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
          {tr('Proactive discovery currently runs on native API model connections.')}
        </Text>
      </If>
      <If when={failure()}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}>
          {failure()}
        </Text>
        <SettingsButton label={tr('Retry')} tone="quiet" onPress={() => void load()} />
      </If>
      <If when={!loading() && !failure() && !choices().length}>
        <SettingsButton
          label={tr('Change discovery model')}
          tone="quiet"
          onPress={props.configure}
        />
      </If>
    </View>
  );
}

export function DiscoveryPanel(props: Props) {
  const theme = () => useResolvedTheme();
  const panelText = () => resolveInteractiveSurfaceTextColors(theme(), 'panel');
  const navigation = useBakaNavigation();
  const open = signal(false);
  return (
    <If when={!navigation?.ownsDiscovery()}>
      <Button
        emphasis="quiet"
        surface="panel"
        accessibilityLabel={tr('Proactive discovery')}
        tooltip={tr('Proactive discovery')}
        style={{
          ...resolveHeaderControlStyle(theme()),
          flexDirection: 'row',
          gap: 6,
          alignItems: 'center',
        }}
        onPress={inputAction(() => open.set(true), null)}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name="activity" color={panelText().secondary} />
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: panelText().secondary }}>
          {tr('Proactive discovery')}
        </Text>
      </Button>
      <If when={open()}>
        <DiscoveryDialog {...props} close={() => open.set(false)} />
      </If>
    </If>
  );
}

export function DiscoveryWorkspace(props: WorkspaceProps) {
  const theme = () => useResolvedTheme();
  return <DiscoveryDialog {...props} workspace />;
}

export function DiscoveryDialog(
  props: (Props & { close(): void; workspace?: false }) | (WorkspaceProps & { workspace: true }),
) {
  const theme = () => useResolvedTheme();
  const panelText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'panel', { includeSelected: true });
  const floatingText = () =>
    resolveInteractiveSurfaceTextColors(theme(), 'floating', { includeSelected: true });
  const narrow = () => props.workspace || windowSize().width < 440;
  const timeFormat = new Intl.DateTimeFormat(currentLocale(), {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  });
  const tasks = signal<AgentScheduledSummary[]>([]),
    selected = signal<string | null>(null);
  const showFollowups = signal(false);
  const visibleTasks = () =>
    showFollowups()
      ? tasks()
      : tasks().filter((task) => !task.backgroundFollowup || task.id === selected());
  const detail = signal<AgentScheduledDetail | null>(null),
    basis = signal<DiscoveryApproval | null>(null);
  const loading = signal(true),
    busy = signal(false),
    editing = signal(false),
    watching = signal(false);
  const showLoading = delayed(loading, LOADING_DELAY_MS);
  // Editing is based on the revision the user opened, not a later watch update.
  const editingPlan = signal<AgentScheduledDetail | null>(null);
  const minutes = signal('30'),
    intent = signal('');
  const cadence = signal<IntervalCadence>(discoveryCadence());
  const workerTools = signal<DiscoveryWorkerTools>('read_only');
  const toolPreview = signal<DiscoveryToolPreview | null>(null);
  const formModel = signal<Pick<DiscoveryApproval, 'model' | 'thinkingLevel'> | null>(null);
  const formTarget = signal<DiscoveryApproval['target'] | null>(null);
  const formChoice = signal<DiscoveryModelDisplay | null>(null);
  const usingNativeFallback = signal(false);
  const intervalError = () =>
    discoveryIntervalError(Number(minutes()), editingPlan()?.task.schedule);
  const selectedTools = signal<DiscoveryToolSelection>({});
  let initialToolSelection: DiscoveryToolSelection | undefined;
  let openedToolPreview = false;
  // Keep explicit choices even while their group is absent from the active preset.
  const draftGroups = new Map<DiscoveryToolGroup, ReadonlySet<string>>();
  const draft = () => ({
    intent: intent(),
    minutes: minutes(),
    cadence: cadence(),
    workerTools: workerTools(),
    model: formModel(),
  });
  let initialDraft = draft();
  const pendingDiscard = signal<(() => void) | null>(null);
  const reapproving = signal(false);
  const deleting = signal(false);
  const browsing = () => !editing() && !deleting();
  // Running a plan now locks only that plan's controls, so the rest of the dialog stays still.
  const triggering = signal<string | null>(null);
  const firing = () => !!detail()?.pendingFire || triggering() === detail()?.task.id;
  const needsRenewedApproval = (plan = detail()) =>
    !!plan && !plan.approved && plan.task.lastError === 'scheduler_authorization_changed';
  const wasApproved = (plan: AgentScheduledDetail | null) =>
    !!plan?.approved || needsRenewedApproval(plan);
  const resolvedWorkerTools = () => discoveryWorkerTools(detail()?.task.effect);
  // Selecting a plan keeps the previous card until the new one arrives, so the dialog does not
  // collapse and regrow; nothing in that card may act until it matches the selection.
  const stale = () => !!detail() && detail()!.task.id !== selected();
  const awaitingApproval = (plan: AgentScheduledSummary) =>
    !plan.approved && (plan.status === 'active' || plan.status === 'paused');
  const zone = localTimeZone();
  const planStatus = (plan: AgentScheduledSummary) => {
    if (plan.pendingFire) return tr('Discovery investigating');
    if (awaitingApproval(plan))
      return tr(
        plan.lastError === 'scheduler_authorization_changed'
          ? 'Discovery needs renewed approval'
          : 'Discovery needs approval',
      );
    if (plan.status === 'completed') return tr('Discovery plan completed');
    if (plan.status === 'expired') return tr('Discovery plan expired');
    if (plan.status === 'paused') return tr('Discovery paused');
    if (plan.nextFireAt == null) return tr('Discovery active');
    return `${tr('Discovery active')} · ${tr('Discovery next check')} ${time(plan.nextFireAt)}`;
  };
  const error = createText();
  const watchError = createText();
  const planSelection = (plan = detail()) => {
    const effect = plan?.task.effect;
    return effect?.kind === 'discovery' ? effect.selectedTools : undefined;
  };
  const unavailableEditTarget = () => {
    const plan = editingPlan();
    if (!plan) return false;
    const current = tasks().find((task) => task.id === plan.task.id);
    return current?.status !== 'active' && current?.status !== 'paused';
  };
  const modelLabel = signal('');
  let displayedModel = '';
  const resolveModel = async (selection: ModelSelection): Promise<DiscoveryModelDisplay | null> => {
    const result = await props.host.query('agent', 'model', {
      backend: { kind: 'model', ...selection },
    });
    if (result.kind !== 'ready') return null;
    const { label, providerId, sourceName } = result.choice;
    return { selection, label, providerId, connectionName: sourceName };
  };
  const describeModel = async (model: ModelSelection) => {
    const key = JSON.stringify(model);
    if (displayedModel === key) return;
    displayedModel = key;
    modelLabel.set(model.modelId);
    const resolved = await resolveModel(model);
    if (alive && displayedModel === key && resolved)
      modelLabel.set(`${resolved.label} · ${resolved.connectionName}`);
  };
  let alive = true,
    generation = 0,
    formGeneration = 0;
  let stream: { next(): Promise<any>; close(): Promise<void> } | null = null;
  cleanup(() => {
    alive = false;
    generation++;
    void stream?.close().catch(() => {});
  });
  // Plans are not conversation controls: going through the session's control would mark
  // the whole session busy and disable the sidebar and conversation while the Host replies.
  const schedule = async (input: unknown) =>
    settingsValue((await props.host.control('schedule', input)).reply) as any;
  const selection = async (backend: BackendIdentity) => {
    if (!props.workspace) return props.selection();
    if (!alive) return null;
    if (backend?.kind === 'model') {
      const resolved = await props.host.query('agent', 'model', { backend });
      if (!alive) return null;
      if (resolved.kind !== 'ready')
        throw new UiError('Model unavailable: {model}. Choose another model.', {
          model: backend.modelId,
        });
      return { model: nativeModelSelection(backend), thinkingLevel: backend.thinkingLevel ?? null };
    }
    const catalog = await readSettingsModels(props.host, () => alive);
    if (!alive || !catalog) return null;
    const fallback = pickFallbackNativeModel(catalog);
    if (!fallback)
      throw new UiError('Add a native API model connection in Models settings to run discovery.');
    return { model: fallback.selection, thinkingLevel: null };
  };
  const capture = async (ticket = formGeneration): Promise<DiscoveryApproval> => {
    const observed = await props.host.query('agent', 'observe', { sessionId: props.sessionId });
    const session = observed.session;
    const target = {
      sessionId: session.id,
      workspace: session.workspace,
      permissions: session.permissions,
      boundaryRevision: session.boundaryRevision,
      binding: session.binding,
    };
    const backend = session.backend ?? observed.rememberedBackend ?? null;
    const nonNative = isNonNativeDiscoveryBackend(backend);
    if (alive && editing() && ticket === formGeneration) {
      formTarget.set(target);
      usingNativeFallback.set(nonNative);
    }
    const chosen = formModel() ?? (await selection(backend));
    if (!chosen) throw new UiError('Choose a model before sending.');
    const picked = {
      model: chosen.model,
      thinkingLevel: chosen.thinkingLevel ?? null,
    };
    const resolved = await resolveModel(picked.model);
    if (alive && ticket === formGeneration) {
      formChoice.set(resolved);
      if (!formModel()) {
        initialDraft.model = picked;
        if (nonNative) formModel.set(picked);
      }
    }
    if (!resolved)
      throw new UiError('Model unavailable: {model}. Choose another model.', {
        model: picked.model.modelId,
      });
    return { target, ...picked };
  };
  const readDetail = async (id: string) => {
    const ticket = ++generation;
    const value = await props.host.query('agent', 'schedules', { kind: 'get', taskId: id });
    if (!alive || selected() !== id || ticket !== generation) return;
    if (
      value.kind !== 'task' ||
      !value.detail ||
      value.detail.task.effect.kind !== 'discovery' ||
      value.detail.task.effect.target.sessionId !== props.sessionId
    )
      throw new UiError('Discovery plan changed');
    detail.set(value.detail);
    if (!editing()) await describeModel(value.detail.task.effect.model);
  };
  const select = async (id: string) => {
    if (busy()) return;
    formGeneration++;
    selected.set(id);
    editing.set(false);
    deleting.set(false);
    error.set('');
    try {
      await readDetail(id);
    } catch (reason) {
      if (!alive) return;
      if (selected() !== id) return;
      detail.set(null);
      error.set(errorText(reason, 'Could not load the discovery plan.'));
    }
  };
  const previewTools = async (
    captured: DiscoveryApproval,
    profile: DiscoveryWorkerTools,
    ticket: number,
    mode: 'draft' | 'refresh',
  ): Promise<boolean> => {
    toolPreview.set(null);
    try {
      const result = await props.host.query('agent', 'schedules', {
        kind: 'preview_discovery',
        effect: { kind: 'discovery', ...captured, workerTools: profile },
        taskId: editingPlan()?.task.id ?? null,
      });
      if (!alive || ticket !== formGeneration) return false;
      if (result.kind !== 'discovery_tools') throw new UiError('Discovery plan changed');
      if (!openedToolPreview && result.approvedNames != null) {
        initialToolSelection = selectedDiscoveryTools(
          result,
          planSelection(editingPlan()),
          result.approvedNames,
        );
      }
      selectedTools.set(
        mode === 'refresh'
          ? selectedDiscoveryTools(result, selectedTools())
          : selectedDiscoveryTools(result, initialToolSelection, undefined, draftGroups),
      );
      openedToolPreview = true;
      toolPreview.set(result);
      return true;
    } catch (reason) {
      if (alive && ticket === formGeneration)
        error.set(errorText(reason, 'Could not load the discovery plan.'));
      return false;
    }
  };
  const changeToolGroup = (group: DiscoveryToolGroup, selection: DiscoveryToolSelection) => {
    const names = Object.keys(selection).filter((name) => selection[name] === group);
    draftGroups.set(group, new Set(names));
    selectedTools.set(selection);
  };
  const changeWorkerTools = (value: string) => {
    const profile = value === 'session' ? 'session' : 'read_only';
    if (workerTools() === profile) return;
    workerTools.set(profile);
    const captured = basis();
    if (captured) {
      error.set('');
      void previewTools(captured, profile, ++formGeneration, 'draft');
    }
  };
  const refreshDraftModel = async (ticket: number) => {
    basis.set(null);
    toolPreview.set(null);
    error.set('');
    try {
      const captured = await capture(ticket);
      if (!alive || ticket !== formGeneration) return;
      basis.set(captured);
      await previewTools(captured, workerTools(), ticket, 'draft');
    } catch (reason) {
      if (alive && ticket === formGeneration)
        error.set(errorText(reason, 'Could not load the discovery plan.'));
    }
  };
  const changeDraftModel = (choice: SettingsModelChoice) => {
    if (busy()) return;
    const from = formModel() ?? basis();
    const level = from?.thinkingLevel;
    formModel.set({
      model: choice.selection,
      thinkingLevel:
        level && (choice.thinkingLevels as readonly ThinkingLevel[]).includes(level) ? level : null,
    });
    void refreshDraftModel(++formGeneration);
  };
  const edit = async (fresh: boolean, approve = false) => {
    const plan = fresh ? null : detail();
    if (busy() || (!fresh && (!plan || stale() || triggering() === plan.task.id))) return;
    const row = plan && tasks().find((task) => task.id === plan.task.id);
    if (row && pressedSwitch(row)) return;
    const ticket = ++formGeneration;
    draftGroups.clear();
    openedToolPreview = false;
    editingPlan.set(plan);
    reapproving.set(approve);
    deleting.set(false);
    const effect = plan?.task.effect;
    const renewing = wasApproved(plan);
    // A Baka-created plan opens with the profile it requested; approving still takes the user's click.
    const profile = plan ? discoveryWorkerTools(effect) : 'read_only';
    // Only a first approval starts from preset defaults. A lost grant starts with no optional tools.
    initialToolSelection = planSelection(plan) ?? (renewing ? {} : undefined);
    workerTools.set(profile);
    toolPreview.set(null);
    selectedTools.set(initialToolSelection ?? {});
    intent.set(plan?.task.intent.body ?? '');
    const schedule = plan?.task.schedule;
    minutes.set(schedule?.kind === 'interval' ? String(schedule.everySeconds / 60) : '30');
    cadence.set(discoveryCadence(schedule));
    editing.set(true);
    usingNativeFallback.set(false);
    formChoice.set(null);
    formTarget.set(effect?.kind === 'discovery' ? effect.target : null);
    formModel.set(
      effect?.kind === 'discovery'
        ? { model: effect.model, thinkingLevel: effect.thinkingLevel ?? null }
        : null,
    );
    initialDraft = draft();
    await refreshDraftModel(ticket);
  };
  const selectDefault = async () => {
    const visible = visibleTasks();
    const first =
      visible.find((plan) => awaitingApproval(plan)) ??
      visible.find((plan) => plan.approved && plan.status === 'active') ??
      visible[0];
    if (first) return select(first.id);
    generation++;
    formGeneration++;
    selected.set(null);
    detail.set(null);
    editing.set(false);
    editingPlan.set(null);
    deleting.set(false);
    error.set('');
    if (!tasks().length) await edit(true);
  };
  const review = async (id: string) => {
    if (selected() !== id || !detail() || stale()) await select(id);
    if (alive && !editing() && selected() === id && detail()) await edit(false, true);
  };
  const watch = async () => {
    if (watching()) return;
    watching.set(true);
    watchError.set('');
    try {
      const opened = await props.host.subscribe('agent', 'watchSchedules', {
        kind: 'discovery',
        sessionId: props.sessionId,
      });
      if (!alive) {
        await opened.close();
        return;
      }
      stream = opened;
      for (;;) {
        const page = await opened.next();
        if (!alive || page === null) break;
        try {
          const rows = await discoveryTasks(page, (cursor, expectedRevision) =>
            props.host.query('agent', 'schedules', {
              kind: 'discovery',
              sessionId: props.sessionId,
              cursor,
              expectedRevision,
            }),
          );
          if (!alive) return;
          tasks.set(rows);
          loading.set(false);
          const id = selected();
          if (id && rows.some((row) => row.id === id)) {
            await readDetail(id);
          } else if (!editing() && !busy()) {
            await selectDefault();
          } else if (id) {
            generation++;
            detail.set(null);
          }
          watchError.set('');
        } catch (reason) {
          if (alive) watchError.set(errorText(reason, 'Could not load the discovery plan.'));
        }
      }
      if (alive) watchError.set(message('Discovery updates disconnected'));
    } catch (reason) {
      if (alive) watchError.set(errorText(reason, 'Could not load the discovery plan.'));
    } finally {
      const opened = stream;
      stream = null;
      await opened?.close().catch(() => {});
      if (alive) {
        loading.set(false);
        watching.set(false);
      }
    }
  };
  void watch();
  const change = async (action: 'trigger_now' | 'delete') => {
    const current = detail();
    const trigger = action === 'trigger_now';
    if (!current || busy() || (trigger && triggering() !== null) || stale()) return;
    const row = tasks().find((task) => task.id === current.task.id);
    if (row && pressedSwitch(row)) return;
    if (trigger) triggering.set(current.task.id);
    else busy.set(true);
    error.set('');
    let deleted = false;
    try {
      const result = await schedule({
        kind: action,
        taskId: current.task.id,
        revision: current.revision,
      });
      if (result.kind === 'conflict') throw new UiError('Discovery plan changed');
      if (result.kind === 'rejected') throw new Error(result.reason);
      if (alive && action === 'delete') {
        tasks.set(tasks().filter((task) => task.id !== current.task.id));
        selected.set(null);
        detail.set(null);
        deleting.set(false);
        deleted = true;
      } else if (alive && selected() === current.task.id) {
        // Another plan may have been selected while this one was starting.
        await readDetail(current.task.id);
      }
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update the discovery plan.'));
    } finally {
      if (alive) {
        if (trigger) triggering.set(null);
        else busy.set(false);
      }
    }
    if (deleted && alive) await selectDefault();
  };
  // A switch flips as soon as it is pressed. The pressed state holds until the watched
  // row moves past the revision it was pressed on, so the list never flips back first.
  const switching = signal<ReadonlyMap<string, { revision: number; active: boolean }>>(new Map());
  const pressedSwitch = (plan: AgentScheduledSummary) => {
    const pressed = switching().get(plan.id);
    return pressed?.revision === plan.revision ? pressed : null;
  };
  // Returns false when a newer press owns the row, so a late reply must stay silent.
  const releaseSwitch = (plan: AgentScheduledSummary) => {
    if (switching().get(plan.id)?.revision !== plan.revision) return false;
    const next = new Map(switching());
    next.delete(plan.id);
    switching.set(next);
    return true;
  };
  const toggle = async (plan: AgentScheduledSummary) => {
    if (busy() || pressedSwitch(plan) || triggering() === plan.id) return;
    const active = plan.status !== 'active';
    switching.set(new Map(switching()).set(plan.id, { revision: plan.revision, active }));
    error.set('');
    try {
      const result = await schedule({
        kind: active ? 'resume' : 'pause',
        taskId: plan.id,
        revision: plan.revision,
      });
      if (result.kind === 'conflict') throw new UiError('Discovery plan changed');
      if (result.kind === 'rejected') {
        // Open the approval form only when it would not pull the user out of another form.
        if (
          active &&
          !editing() &&
          !busy() &&
          [
            'scheduler_authorization_changed',
            'background_model_route_changed',
            'scheduler_user_approval_required',
            'agent_model_unavailable',
            'agent_authentication_required',
            'agent_workspace_unavailable',
          ].includes(result.reason)
        ) {
          if (!alive || !releaseSwitch(plan)) return;
          await review(plan.id);
          return;
        }
        throw new Error(result.reason);
      }
      // Without the watch stream no newer revision arrives to release the switch.
      if (alive && !watching()) void watch();
    } catch (reason) {
      if (!alive || !releaseSwitch(plan)) return;
      error.set(errorText(reason, 'Could not update the discovery plan.'));
    }
  };
  const save = async () => {
    const captured = basis(),
      preview = toolPreview();
    if (!captured || !preview || busy() || unavailableEditTarget()) return;
    const current = editingPlan(),
      id = current?.task.id;
    let input;
    try {
      input = discoveryInput(
        captured,
        current?.task.title ?? tr('Proactive discovery'),
        intent(),
        Number(minutes()),
        Date.now(),
        timeFormat.resolvedOptions().timeZone ?? 'UTC',
        current,
        { cadence: cadence(), workerTools: workerTools() },
      );
      const chosen = selectedTools();
      input.approvedTools = approvedDiscoveryNames(preview, chosen);
      // Keep an unchanged preset grant (and its one-time follow-ups) on timing-only edits.
      const keepPresetGrant =
        current?.approved &&
        !reapproving() &&
        sameValue(current.task.effect, input.task.effect) &&
        sameValue(input.approvedTools, preview.approvedNames);
      if (input.task.effect.kind === 'discovery' && !keepPresetGrant) {
        input.task.effect.selectedTools = chosen;
      }
    } catch {
      error.set(message('Discovery invalid settings'));
      return;
    }
    busy.set(true);
    error.set('');
    try {
      const latest = await capture();
      if (!alive) return;
      if (!sameValue(latest, captured)) {
        basis.set(latest);
        if (await previewTools(latest, workerTools(), ++formGeneration, 'refresh'))
          throw new UiError('Discovery settings changed');
        return;
      }
      const result = await schedule(
        id && current
          ? {
              kind: reapproving() ? 'approve' : 'update',
              taskId: id,
              revision: current.revision,
              input,
            }
          : { kind: 'create', input },
      );
      if (!alive) return;
      if (result.kind === 'conflict') throw new UiError('Discovery plan changed');
      if (result.kind === 'rejected') {
        if (result.reason === 'scheduler_authorization_changed') {
          const ticket = ++formGeneration;
          const refreshed = await capture(ticket);
          if (!alive) return;
          basis.set(refreshed);
          if (await previewTools(refreshed, workerTools(), ticket, 'refresh'))
            throw new UiError('Discovery settings changed');
          return;
        }
        if (result.reason === 'scheduler_discovery_tools_changed') {
          if (await previewTools(latest, workerTools(), ++formGeneration, 'refresh'))
            throw new UiError('Discovery tool catalog changed');
          return;
        }
        throw new Error(result.reason);
      }
      if (selected() !== result.taskId) detail.set(null);
      selected.set(result.taskId);
      editing.set(false);
      await readDetail(result.taskId);
    } catch (reason) {
      if (alive) error.set(errorText(reason, 'Could not update the discovery plan.'));
    } finally {
      if (alive) busy.set(false);
    }
  };
  const state = (): MessageKey => {
    const current = detail();
    if (!current) return 'Discovery not enabled';
    const phase = current.investigation?.phase;
    if (phase)
      return {
        investigating: 'Discovery investigating',
        delivering: 'Discovery delivering',
        stopping: 'Discovery stopping',
      }[phase] as MessageKey;
    if (current.pendingFire) return 'Discovery queued';
    if (current.task.status === 'completed') return 'Discovery plan completed';
    if (current.task.status === 'expired') return 'Discovery plan expired';
    if (needsRenewedApproval(current)) return 'Discovery needs renewed approval';
    if (!current.approved) return 'Discovery needs approval';
    return current.task.status === 'active' ? 'Discovery active' : 'Discovery paused';
  };
  const snapshot = () => {
    const effect = detail()?.task.effect;
    return effect?.kind === 'discovery' ? effect : null;
  };
  const last = () => detail()?.task.runs[0];
  const editablePlan = () => isDiscoveryPlanEditable(detail());
  const deleteDisabled = () => busy() || stale() || firing();
  const time = (at: number | null | undefined) => (at == null ? tr('None') : timeFormat.format(at));
  const nextCheck = () => {
    const plan = detail();
    if (plan?.task.status !== 'active' || !plan.approved) return tr('None');
    return plan.pendingFire ? tr('Discovery next check pending') : time(plan.task.nextFireAt);
  };
  const worker = () => detail()?.investigation?.sessionId ?? last()?.sessionId;
  const unsaved = () => {
    const current = draft();
    current.model ??= initialDraft.model;
    if (!sameValue(current, initialDraft)) return true;
    const preview = toolPreview();
    return (
      draftGroups.size > 0 &&
      (!preview ||
        !sameValue(selectedTools(), selectedDiscoveryTools(preview, initialToolSelection)))
    );
  };
  const leave = (exit?: () => void) => {
    if (busy() || deleting() || pendingDiscard()) return false;
    if (props.workspace && editing() && unsaved()) {
      pendingDiscard.set(exit ?? props.close);
      return false;
    }
    exit?.();
    return true;
  };
  const cancel = () => {
    if (busy()) return;
    if (pendingDiscard()) {
      pendingDiscard.set(null);
      return;
    }
    if (deleting()) {
      deleting.set(false);
      return;
    }
    if (editing() && tasks().length) {
      leave(() => {
        if (selected() && tasks().some((task) => task.id === selected())) void select(selected()!);
        else void selectDefault();
      });
    } else leave(props.close);
  };
  const toggleFollowups = async () => {
    showFollowups.set(!showFollowups());
    if (
      !showFollowups() &&
      tasks().some((task) => task.id === selected() && task.backgroundFollowup)
    ) {
      selected.set(null);
    }
    if (!selected()) await selectDefault();
  };
  const action = (label: MessageKey, onPress: () => void, disabled = false) => (
    <SettingsButton
      label={tr(label)}
      onPress={onPress}
      disabled={busy() || disabled}
      tone="quiet"
    />
  );
  const newPlan = () => (
    <If when={!editing() && tasks().length > 0}>
      <SettingsButton
        label={tr('New discovery plan')}
        icon="plus"
        tone="quiet"
        disabled={busy() || deleting()}
        onPress={() => void edit(true)}
      />
    </If>
  );
  const intervalInput = () => (
    <View style={{ width: narrow() ? 80 : 64, height: platform.idiom === 'terminal' ? 16 : 28 }}>
      <SettingsInlineInput
        label={tr('Discovery interval (minutes)')}
        value={minutes()}
        change={minutes.set}
        disabled={busy()}
      />
    </View>
  );
  const content = () => (
    <>
      <If when={editing()}>
        <DialogHeader
          title={tr(editingPlan() ? 'Edit discovery plan title' : 'New discovery plan title')}
        />
      </If>
      <If when={!editing() && !props.workspace}>
        <DialogHeader
          title={tr('Proactive discovery')}
          trailing={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              {newPlan()}
              <If when={browsing()}>
                <DialogClose disabled={busy()} onPress={props.close} />
              </If>
            </View>
          }
        />
      </If>
      <Scroll
        style={{ minHeight: 0, flexShrink: 1, flexGrow: props.workspace ? 1 : 0 }}
        contentStyle={{ gap: 12, paddingRight: props.workspace ? 0 : 4 }}
      >
        <If when={showLoading()}>
          <LoadingIndicator label={tr('Loading…')} color={theme().colors.muted} />
        </If>
        <If when={!editing() && visibleTasks().length > 0}>
          <View style={{ gap: 2 }}>
            <Each of={visibleTasks()} key={(plan) => plan.id}>
              {(plan) => {
                const current = () => selected() === plan().id;
                const stackReview = () => narrow() && awaitingApproval(plan());
                const hovered = signal(false);
                const switchable = () =>
                  plan().approved && (plan().status === 'active' || plan().status === 'paused');
                return (
                  <View
                    onMouseEnter={() => hovered.set(true)}
                    onMouseLeave={() => hovered.set(false)}
                    style={{
                      flexDirection: stackReview() ? 'column' : 'row',
                      alignItems: stackReview() ? 'stretch' : 'center',
                      gap: stackReview() ? 0 : 8,
                      paddingBottom: stackReview() ? 8 : 0,
                      paddingRight: 8,
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      ...(current()
                        ? resolveSelectedRowStyle(theme())
                        : hovered() && !busy()
                          ? { backgroundColor: theme().surfaces.panel.states.hover }
                          : {}),
                    }}
                  >
                    <Button
                      emphasis="bare"
                      surface="panel"
                      accessibilityLabel={plan().title}
                      tooltip={plan().title}
                      selected={current()}
                      disabled={busy()}
                      onPress={() => void select(plan().id)}
                      focusStyle={resolveFocusRingStyle(theme())}
                      style={{
                        flex: stackReview() ? undefined : 1,
                        minWidth: 0,
                        minHeight: 0,
                        flexDirection: 'column',
                        alignItems: 'stretch',
                        paddingHorizontal: 10,
                        paddingVertical: 8,
                        borderRadius: resolveThemeNominalRadius(theme(), 8),
                        gap: 2,
                      }}
                    >
                      <Text
                        style={[
                          {
                            ...resolveReadingTextStyle(theme()),
                            color: panelText().text,
                            fontWeight: current() ? FONT_WEIGHTS.medium : undefined,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {plan().title}
                      </Text>
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          fontVariant: ['tabular-nums'],
                          color: awaitingApproval(plan())
                            ? panelText().accent
                            : panelText().secondary,
                        }}
                      >
                        {planStatus(plan())}
                        {narrow()
                          ? ''
                          : ` · ${formatScheduleCaption(plan().schedule, plan().timezone, zone)}`}
                      </Text>
                    </Button>
                    <If when={awaitingApproval(plan())}>
                      <SettingsButton
                        label={tr('Review and enable discovery')}
                        tone="primary"
                        style={narrow() ? { alignSelf: 'flex-end' } : undefined}
                        disabled={busy() || !!plan().pendingFire}
                        onPress={() => void review(plan().id)}
                      />
                    </If>
                    <If when={switchable()}>
                      <SettingsSwitchControl
                        accessibilityLabel={tr(
                          plan().status === 'active' ? 'Pause discovery' : 'Resume discovery',
                        )}
                        checked={pressedSwitch(plan())?.active ?? plan().status === 'active'}
                        disabled={
                          busy() ||
                          triggering() === plan().id ||
                          (plan().status === 'paused' && !!plan().pendingFire)
                        }
                        onChange={() => void toggle(plan())}
                      />
                    </If>
                  </View>
                );
              }}
            </Each>
          </View>
        </If>
        <If when={!editing() && tasks().some((task) => task.backgroundFollowup)}>
          {action(
            showFollowups() ? 'Hide background follow-ups' : 'View background follow-ups',
            () => void toggleFollowups(),
          )}
        </If>
        <If when={!editing() && detail() !== null}>
          <View
            style={[
              props.workspace
                ? formDivider()
                : {
                    padding: 12,
                    borderRadius: resolveThemeNominalRadius(theme(), 10),
                    backgroundColor: theme().surfaces.group.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                    gap: 6,
                  },
              { pointerEvents: stale() ? 'none' : 'auto' },
            ]}
          >
            <View style={formRow}>
              <Text style={{ ...formLabel(), fontWeight: FONT_WEIGHTS.medium }}>{tr(state())}</Text>
              <Menu
                align="end"
                offset={4}
                margin={8}
                {...dropdownMotionConfig(theme(), 'bottom', 'end')}
                popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 144 }}
                trigger={
                  <Button
                    emphasis="quiet"
                    surface="panel"
                    pressScale="icon"
                    accessibilityLabel={tr('More')}
                    tooltip={tr('More')}
                    disabled={deleteDisabled() || deleting()}
                    style={resolveHeaderControlStyle(theme())}
                    focusStyle={resolveFocusRingStyle(theme())}
                  >
                    <Icon name="more" color={panelText().secondary} />
                  </Button>
                }
              >
                <MenuItem
                  accessibilityLabel={tr('Delete')}
                  disabled={deleteDisabled() || deleting()}
                  onSelect={() => deleting.set(true)}
                  style={resolveMenuRowStyle(theme())}
                  hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                  focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                >
                  <Icon name="trash" size={14} color={floatingText().danger} />
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color: floatingText().danger,
                    }}
                  >
                    {tr('Delete')}
                  </Text>
                </MenuItem>
              </Menu>
            </View>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.secondary,
                fontVariant: ['tabular-nums'],
              }}
            >
              {tr('Discovery next check')}: {nextCheck()}
            </Text>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.secondary,
                fontVariant: ['tabular-nums'],
              }}
            >
              {tr('Discovery last check')}:{' '}
              {last()
                ? time(last()?.at) + ' · ' + tr(discoveryOutcome(last()))
                : tr('Discovery no history')}
            </Text>
            <If when={narrow()}>
              <Text
                style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.secondary }}
              >
                {formatScheduleCaption(detail()!.task.schedule, detail()!.timezone, zone)}
              </Text>
            </If>
            <If when={detail()!.task.lastError && !needsRenewedApproval()}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: theme().colors.danger,
                  userSelect: 'text',
                }}
              >
                {detail()!.task.lastError}
              </Text>
            </If>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 4 }}>
              <If when={detail()!.task.status === 'active'}>
                <SettingsButton
                  label={tr('Run discovery now')}
                  onPress={() => void change('trigger_now')}
                  disabled={
                    busy() ||
                    triggering() !== null ||
                    stale() ||
                    !!detail()!.pendingFire ||
                    !detail()!.approved
                  }
                />
              </If>
              <If when={worker()}>
                {(id) =>
                  action(
                    detail()?.pendingFire && !detail()?.investigation
                      ? 'Open previous investigation'
                      : 'Open investigation',
                    () => props.openWorker(id()),
                  )
                }
              </If>
              <If when={editablePlan()}>
                {action(
                  'Edit discovery plan',
                  () => void edit(false, !detail()!.approved),
                  firing(),
                )}
              </If>
            </View>
          </View>
        </If>
        <If when={!editing() && snapshot() !== null}>
          <View style={{ gap: 4 }}>
            <Text
              style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.secondary }}
            >
              {tr('Discovery permissions')}:{' '}
              {resolvedWorkerTools() === 'session'
                ? tr('Use standard Session tools') +
                  ' · ' +
                  accessLabel(snapshot()!.target.permissions.access)
                : tr('Use read-only investigation tools')}
            </Text>
            <If when={planSelection() != null}>
              <Text
                style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.secondary }}
              >
                {discoverySelectionLabel(planSelection()!)}
              </Text>
            </If>
            <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
              <Text
                style={{
                  ...resolveSecondaryTextStyle(theme()),
                  color: theme().colors.secondary,
                  flexShrink: 1,
                }}
              >
                {tr('Discovery model')}: {modelLabel()}
              </Text>
              <If when={editablePlan()}>
                {action(
                  'Change discovery model',
                  () => void edit(false, !detail()!.approved),
                  stale() || firing(),
                )}
              </If>
            </View>
          </View>
        </If>
        <If when={editing()}>
          <View style={{ gap: 12 }}>
            <View style={{ gap: 6 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text style={formLabel()}>{tr('Discovery direction')}</Text>
                <Text
                  style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}
                >
                  {tr('Optional')}
                </Text>
              </View>
              <View style={{ height: platform.idiom === 'terminal' ? 40 : 56 }}>
                <SettingsEditor
                  label={tr('Discovery instructions')}
                  placeholder={tr('Discovery broad placeholder')}
                  value={intent()}
                  change={intent.set}
                  disabled={busy()}
                />
              </View>
            </View>
            <If
              when={!editingPlan() || editingPlan()!.task.schedule.kind === 'interval'}
              else={
                <If
                  when={editingPlan()?.task.schedule.kind === 'script'}
                  else={
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(theme()),
                        color: theme().colors.secondary,
                      }}
                    >
                      {tr('Discovery existing schedule')}
                    </Text>
                  }
                >
                  {() => (
                    <View style={{ gap: 6 }}>
                      <View style={{ gap: 2 }}>
                        <Text
                          style={{
                            ...resolveReadingTextStyle(theme()),
                            color: theme().colors.text,
                            fontWeight: FONT_WEIGHTS.medium,
                          }}
                        >
                          {tr('Script condition')}
                        </Text>
                        <Text
                          style={{
                            ...resolveSecondaryTextStyle(theme()),
                            color: theme().colors.secondary,
                          }}
                        >
                          {(() => {
                            const plan = editingPlan();
                            if (!plan || plan.task.schedule.kind !== 'script') return '';
                            return formatScheduleCaption(plan.task.schedule, plan.timezone, zone);
                          })()}
                        </Text>
                      </View>
                      <View
                        style={{
                          borderRadius: resolveThemeNominalRadius(theme(), 8),
                          backgroundColor: theme().colors.surface,
                          borderWidth: theme().geometry.lineWidth,
                          borderColor: theme().colors.lineSoft,
                          overflow: 'hidden',
                        }}
                      >
                        <Scroll style={{ maxHeight: 200 }} contentStyle={{ padding: 12 }}>
                          <Text
                            style={{
                              ...resolveCodeTextStyle(theme()),
                              fontSize: FONT_SIZES.caption,
                              color: theme().colors.text,
                              userSelect: 'text',
                            }}
                          >
                            {(() => {
                              const schedule = editingPlan()?.task.schedule;
                              return schedule?.kind === 'script' ? schedule.source : '';
                            })()}
                          </Text>
                        </Scroll>
                      </View>
                    </View>
                  )}
                </If>
              }
            >
              <SettingsSelect
                flush
                label={tr('Discovery schedule')}
                value={cadence()}
                choices={[
                  { value: 'after_completion', title: tr('Discovery after completion') },
                  { value: 'fixed', title: tr('Discovery fixed interval') },
                ]}
                change={(value) => cadence.set(value === 'fixed' ? 'fixed' : 'after_completion')}
                disabled={busy()}
                trailing={
                  <If when={!narrow()}>
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                      {intervalInput()}
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: theme().colors.secondary,
                        }}
                      >
                        {tr('Discovery minutes')}
                      </Text>
                    </View>
                  </If>
                }
              />
              <If when={narrow()}>
                <View style={formRow}>
                  <Text style={formLabel()}>{tr('Discovery interval (minutes)')}</Text>
                  {intervalInput()}
                </View>
              </If>
              <If when={intervalError()}>
                {(reason) => (
                  <Text
                    style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}
                  >
                    {tr(
                      reason() === 'too_long'
                        ? 'Discovery interval too long'
                        : 'Discovery invalid settings',
                    )}
                  </Text>
                )}
              </If>
            </If>
          </View>
          <View style={formDivider()}>
            <DiscoveryModelField
              host={props.host}
              model={formModel()?.model ?? basis()?.model ?? null}
              verified={formChoice()}
              nativeFallbackNotice={usingNativeFallback()}
              disabled={busy()}
              change={changeDraftModel}
              configure={() =>
                leave(() => {
                  props.close();
                  props.chooseModel();
                })
              }
            />
          </View>
          <View style={formDivider()}>
            <View style={narrow() ? { gap: 6 } : { ...formRow, flexWrap: 'wrap' }}>
              <Text style={formLabel()}>{tr('Discovery permissions')}</Text>
              <SegmentedControl
                size="sm"
                accessibilityLabel={tr('Discovery permissions')}
                fullWidth={narrow()}
                options={[
                  { value: 'read_only' as const, label: tr('Use read-only investigation tools') },
                  { value: 'session' as const, label: tr('Use standard Session tools') },
                ]}
                value={workerTools()}
                disabled={busy() || !basis()}
                onChange={(profile) => changeWorkerTools(profile)}
                segmentStyle={
                  narrow()
                    ? {
                        flex: 1,
                        minWidth: 0,
                        minHeight: 32,
                        paddingHorizontal: 4,
                        paddingVertical: 4,
                      }
                    : settingsSegmentStyle()
                }
                textStyle={{ ...resolveSecondaryTextStyle(theme()), textAlign: 'center' }}
              />
            </View>
            <If when={toolPreview() !== null}>
              <DiscoveryToolPicker
                preview={toolPreview()!}
                selection={selectedTools()}
                change={changeToolGroup}
                disabled={busy()}
              />
            </If>
            <If when={workerTools() === 'session' && formTarget()}>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
                {tr('Discovery workspace scope', {
                  access: accessLabel(formTarget()!.permissions.access),
                })}
                {' ' + discoveryExternalToolNotice(selectedTools())}
              </Text>
            </If>
            <If when={toolPreview() && Object.values(selectedTools()).includes('read_files')}>
              <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
                {tr('Discovery Read scope')}
              </Text>
            </If>
          </View>
          <If when={unavailableEditTarget()}>
            <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}>
              {tr('Discovery plan changed')}
            </Text>
            {action('New discovery plan', () => leave(() => void edit(true)))}
          </If>
        </If>
        <If when={!editing() && detail()?.task.status === 'paused' && !detail()?.approved}>
          <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.muted }}>
            {tr(
              resolvedWorkerTools() === 'session'
                ? 'Discovery permission notice'
                : 'Discovery read-only notice',
            )}
          </Text>
        </If>
      </Scroll>
      <If when={Boolean(error() || (!appUpdater.isInstalling() && watchError()))}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.danger }}>
          {renderText(error() || (appUpdater.isInstalling() ? '' : watchError()))}
        </Text>
      </If>
      <If when={editing() && platform.idiom !== 'terminal'}>
        <View
          style={{ height: theme().geometry.lineWidth, backgroundColor: theme().colors.lineSoft }}
        />
      </If>
      <If when={pendingDiscard()}>
        {(exit) => (
          <DialogFooter>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.text,
                width: narrow() ? '100%' : undefined,
              }}
            >
              {tr('Discard unsaved changes?')}
            </Text>
            {action('Keep editing', cancel)}
            <SettingsButton
              label={tr('Discard changes')}
              fill={theme().surfaces.panel.background}
              tone="danger"
              onPress={() => {
                const proceed = exit();
                pendingDiscard.set(null);
                editing.set(false);
                proceed();
              }}
            />
          </DialogFooter>
        )}
      </If>
      <If when={!pendingDiscard() && (!browsing() || !watching())}>
        <DialogFooter>
          <If when={editing() && !deleting()}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.muted,
                flexGrow: 1,
                flexBasis: narrow() ? '100%' : 0,
              }}
            >
              {tr('Discovery model cost')}
            </Text>
          </If>
          <If when={deleting()}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.text,
                width: narrow() ? '100%' : undefined,
              }}
            >
              {tr('Delete discovery plan?')}
            </Text>
            <SettingsButton
              label={tr('Cancel')}
              tone="quiet"
              disabled={busy()}
              onPress={() => deleting.set(false)}
            />
            <SettingsButton
              label={tr('Delete')}
              tone="danger"
              disabled={deleteDisabled()}
              onPress={() => void change('delete')}
            />
          </If>
          <If when={!deleting()}>
            <If when={!watching()}>{action('Refresh', () => void watch())}</If>
            <If when={editing()}>
              {' '}
              <SettingsButton
                label={tr('Cancel')}
                tone="quiet"
                onPress={cancel}
                disabled={busy()}
              />
              <SettingsButton
                label={tr(
                  reapproving() && (editingPlan()?.approved || needsRenewedApproval(editingPlan()))
                    ? 'Approve and resume discovery'
                    : editingPlan() && !reapproving()
                      ? 'Approve and save discovery'
                      : 'Approve and enable discovery',
                )}
                tone="primary"
                onPress={() => void save()}
                disabled={
                  busy() ||
                  loading() ||
                  !basis() ||
                  !!intervalError() ||
                  !toolPreview() ||
                  (!!editingPlan() && !!detail()?.pendingFire) ||
                  unavailableEditTarget()
                }
              />
            </If>
          </If>
        </DialogFooter>
      </If>
    </>
  );
  if (props.workspace) {
    const attach = props.attach;
    attach(leave);
    cleanup(() => attach());
    const focused = signal(false);
    effect(() => {
      if (focused() && !hasOpenModalSurface())
        return keymap.bind('escape', cancel, { when: 'always' });
    });
    return (
      <>
        {props.header(
          <If when={!editing() && tasks().length > 0}>
            <Button
              emphasis="quiet"
              surface="panel"
              pressScale="icon"
              accessibilityLabel={tr('New discovery plan')}
              tooltip={tr('New discovery plan')}
              tooltipPlacement="bottom"
              disabled={busy() || deleting()}
              onPress={() => void edit(true)}
              style={{
                width: COMPACT_HEADER_BUTTON_SIZE,
                minHeight: COMPACT_HEADER_BUTTON_SIZE,
                height: COMPACT_HEADER_BUTTON_SIZE,
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
                borderRadius: resolveThemeNominalRadius(theme(), COMPACT_HEADER_BUTTON_RADIUS),
                flexShrink: 0,
              }}
            >
              <Icon name="plus" size={16} color={panelText().secondary} />
            </Button>
          </If>,
        )}
        <View
          onFocusIn={() => focused.set(true)}
          onFocusOut={() => focused.set(false)}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 0,
            paddingHorizontal: CARD_GAP,
            paddingTop: CARD_GAP,
            paddingBottom: 2 * CARD_GAP,
            gap: 12,
          }}
        >
          {content()}
        </View>
      </>
    );
  }
  return (
    <ModalDialog size="form" dismissOnBackdrop={browsing()} onCancel={cancel}>
      {content()}
    </ModalDialog>
  );
}
