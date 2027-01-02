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

import { sameHistoryRow } from './history';
import { createPendingRecovery } from './pendingRecovery';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Tooltip,
  layeredColor,
  resolveActionFocusStyle,
  resolveButtonRecipe,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveInteractiveSurfaceTextColors,
  resolveOnSolidColor,
  resolveSecondaryTextStyle,
  resolveSheetStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  createText,
  UiError,
  errorText,
  renderText,
  type UiText,
  message as uiMessage,
} from './text';
import { AgentLoader, createRiseMotion } from './Loading';
import { tr } from './locale';
import { cleanup, computed, effect, inputAction, platform, signal, Scroll, Text, View } from 'nsh';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { ViewRef } from 'nsh';
import { useHost } from './host';
import { hasOpenModalSurface } from './ModalDialog';
import type { RootClient } from './rootClient';
import { keymap } from 'nsh';

import type {
  InteractionAnswer,
  AgentInteractionRespond,
  AgentInteractionResult,
  HistoryRowAddress,
  InteractionOutcome,
  InteractionRecord,
  InteractionRequest,
  PermissionScope,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const shortcut = (label: string, keystroke: string) => `${label} · ${keymap.label(keystroke)}`;
const bodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: useResolvedTheme().terminal ? 16 : 24,
});
const codeTextStyle = () => ({
  fontFamily: 'monospace',
  fontSize: FONT_SIZES.secondary,
  lineHeight: useResolvedTheme().terminal ? 16 : 20,
});
const inputTextStyle = () => ({
  fontSize: isTouchIdiom() ? 16 : FONT_SIZES.body,
  lineHeight: useResolvedTheme().terminal ? 16 : isTouchIdiom() ? 22 : 20,
});
const layeredSelected = (fill: string) => {
  const t = useResolvedTheme();
  return t.terminal
    ? t.colors.raised
    : layeredColor(fill, t.colors.text, 'selected', t.dark, t.highContrast);
};
import {
  clampQuestionStep,
  findUnansweredQuestionStep,
  isQuestionAnswerReady,
  nextQuestionStep,
  type QuestionAnswerDraft,
} from './interactionQuestion';
import { SegmentedControl, type SegmentedOption } from '@maka-agent/ui';
import { Icon } from './Icon';
import { CapabilityRequest, computerCapability } from './CapabilityRequest';
import {
  SessionApprovalRequest,
  interactionPermissions,
  isSessionApprovalReady,
} from './SessionApprovalRequest';
import { FormRequest } from './FormRequest';
import { SystemPermissionRequest } from './SystemPermissionRequest';
import {
  parseQuickToolsApprovalRows,
  parseQuickToolsBindingClientId,
  parseSettingsApprovalChanges,
} from './settingsApprovalDiff';
import { formatInputSourceLabel } from './inputSourcePreferences';
import { getQuickToolsAgentBridge, subscribeQuickToolsAgentBridge } from './quickToolsSettingsBus';
import {
  formSubmission,
  initialForm,
  utf8Bytes as interactionBytes,
  type FormDraft,
} from './interaction-form';

type InteractionControl = (
  method: 'respond',
  input: AgentInteractionRespond,
) => Promise<AgentInteractionResult>;
type InteractionOwner = { sessionId: string; requestId: string };
type ApprovalSource = Pick<
  Extract<InteractionRequest, { kind: 'service_approval' }>,
  'kind' | 'through' | 'toolUseId' | 'toolName'
>;
export function InteractionAction(props: {
  label: string;
  accessibilityLabel?: string;
  onPress: () => void;
  disabled?: boolean;
  primary?: boolean;
  icon?: 'refresh' | 'terminal';
  tooltip?: string;
  testID?: string;
}) {
  const theme = () => useResolvedTheme();
  const primaryFill = () => Boolean(props.primary && !props.disabled);
  const recipe = () =>
    resolveButtonRecipe(theme(), {
      emphasis: primaryFill() ? 'primary' : 'default',
      surface: 'sheet',
      disabled: Boolean(props.disabled),
      fill: primaryFill() ? undefined : theme().surfaces.group.background,
    });
  return (
    <Button
      testID={props.testID}
      emphasis={primaryFill() ? 'primary' : 'default'}
      surface="sheet"
      fill={primaryFill() ? undefined : theme().surfaces.group.background}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      disabled={props.disabled}
      onPress={props.onPress}
      tooltip={props.tooltip ? <Tooltip content={props.tooltip} /> : undefined}
      style={{
        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
        minWidth: 32,
        paddingHorizontal: 12,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        backgroundColor: recipe().backgroundColor,
      }}
      hoverStyle={{ backgroundColor: recipe().hoverBackgroundColor }}
      activeStyle={{ backgroundColor: recipe().pressBackgroundColor }}
      focusVisibleStyle={
        props.primary ? resolveActionFocusStyle(theme()) : resolveControlFocusStyle(theme())
      }
    >
      <If when={props.icon}>
        <Icon name={props.icon!} color={recipe().iconColor} />
      </If>
      <Text
        style={{
          ...bodyTextStyle(),
          flexShrink: 1,
          color: recipe().foregroundColor,
          fontWeight: props.primary ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
        }}
      >
        {props.label}
      </Text>
    </Button>
  );
}

export function interactionOutcomeSummary(outcome: InteractionOutcome): UiText {
  if (outcome.kind === 'form_answer')
    return outcome.action === 'accept'
      ? uiMessage('Form submitted · {count} fields', { count: Object.keys(outcome.values).length })
      : outcome.action === 'decline'
        ? uiMessage('Form declined')
        : uiMessage('Form cancelled');
  if (outcome.kind === 'question_answer') return uiMessage('Answers submitted');
  if (outcome.kind === 'permissions_decision')
    return outcome.decision.decision === 'allow'
      ? uiMessage('Access allowed · {scope}', {
          scope: uiMessage(
            outcome.decision.scope === 'once'
              ? 'This call'
              : outcome.decision.scope === 'run'
                ? 'This run'
                : 'This session',
          ),
        })
      : uiMessage('Access denied');
  if (outcome.kind === 'session_approval_decision')
    return outcome.decision === 'allow'
      ? uiMessage('Child decision approved')
      : uiMessage('Child decision denied');
  if (outcome.kind === 'service_approval_decision')
    return outcome.decision === 'allow'
      ? uiMessage('Tool call allowed')
      : uiMessage('Tool call denied');
  if (outcome.kind === 'client_capability_decision')
    return outcome.decision === 'allow'
      ? uiMessage('Capability allowed')
      : uiMessage('Capability denied');
  if (outcome.kind === 'system_permission_granted') return uiMessage('System permissions granted');
  if (outcome.kind === 'human_handover_completed') return uiMessage('Response recorded');
  if (outcome.kind === 'historical_decision') return outcome.decision;
  return uiMessage('Request closed · {reason}', { reason: outcome.reason.replaceAll('_', ' ') });
}

export function InteractionComposer({
  sessionId,
  requestId,
  control,
  focusComposer,
  confirming,
  openBeside,
  openTerminal,
  root,
}: {
  sessionId: string;
  requestId: string;
  control: InteractionControl;
  focusComposer(): void;
  confirming(): boolean;
  openBeside?: (sessionId: string) => void;
  openTerminal?: (processRef: string) => void;
  root?: RootClient;
}) {
  const host = useHost();
  const query = root?.query ?? host.query;
  const record = signal<InteractionRecord | null>(null);
  const child = signal<InteractionRecord | null>(null);
  const childTitle = signal('');
  const phase = signal<'idle' | 'refreshing' | 'responding'>('idle');
  const loading = () => phase() === 'refreshing';
  const busy = () => phase() === 'responding';
  const uncertain = signal(false);
  const pending = signal(false),
    error = createText();
  const scope = signal<PermissionScope>('once');
  const answers = signal<QuestionAnswerDraft[]>([]);
  const activeQuestion = signal(0);
  const formDrafts = signal<FormDraft[]>([]);
  let originalForm: string | null = null;
  const argumentsText = signal(''),
    argumentTotal = signal<number | null>(null);
  const argumentBusy = signal(false),
    argumentError = createText();
  let argumentPosition: HistoryRowAddress | null = null;
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const request = () => record()?.request;
  const sessionApprovalRequest = () => {
    const current = request();
    return current?.kind === 'session_approval' ? current : null;
  };
  const detailRequest = () => (sessionApprovalRequest() ? child()?.request : request());
  const detailSessionId = () => sessionApprovalRequest()?.sessionId ?? sessionId;
  const sessionApprovalReady = () =>
    isSessionApprovalReady(child(), completeArguments() && !argumentBusy() && !argumentError());
  const approvalRequest = () => {
    const current = detailRequest();
    return current?.kind === 'service_approval' ? current : null;
  };
  const settingsChanges = computed(() => {
    const current = approvalRequest();
    if (!current || current.service !== 'settings' || current.toolName !== 'SettingsUpdate')
      return null;
    return parseSettingsApprovalChanges(current.method);
  });
  const permissionsRequest = () => {
    const current = detailRequest();
    return current?.kind === 'permissions' ? current : null;
  };
  const questionRequest = () => {
    const current = request();
    return current?.kind === 'question' ? current : null;
  };
  const formRequest = () => {
    const current = request();
    return current?.kind === 'form' ? current : null;
  };
  const capabilityRequest = () => {
    const current = request();
    return current?.kind === 'client_capability' ? current : null;
  };
  const systemPermissionRequest = () => {
    const current = request();
    return current?.kind === 'system_permission' ? current : null;
  };
  const humanHandoverRequest = () => {
    const current = request();
    return current?.kind === 'human_handover' ? current : null;
  };
  const quickToolsBridge = signal(getQuickToolsAgentBridge());
  cleanup(subscribeQuickToolsAgentBridge((next) => quickToolsBridge.set(next)));
  const quickToolsApproval = () => {
    const current = approvalRequest();
    return current &&
      current.service === 'quick_tools' &&
      current.toolName === 'QuickToolsSettingsUpdate'
      ? current
      : null;
  };
  const quickToolsTargetState = (): 'ready' | 'reconnecting' | 'other_desktop' | 'other_client' => {
    const current = quickToolsApproval();
    if (!current) return 'other_client';
    const targetClientId = parseQuickToolsBindingClientId(current.binding);
    const bridge = quickToolsBridge();
    if (!bridge) return 'other_client';
    if (!targetClientId || bridge.clientId !== targetClientId) return 'other_desktop';
    return bridge.connected ? 'ready' : 'reconnecting';
  };
  const quickToolsChanges = computed(() => {
    const current = quickToolsApproval();
    if (!current) return null;
    const bridge = quickToolsBridge();
    return parseQuickToolsApprovalRows(current.method, {
      translate: (key, values) => tr(key as Parameters<typeof tr>[0], values),
      formatShortcut: (value) => keymap.label(value),
      formatInputSource: (id) => formatInputSourceLabel(id),
      resolveCommandTitle: bridge ? (key) => bridge.resolveCommandTitle(key) : undefined,
    });
  });
  // Out-of-band interactions use dedicated confirm/cancel answer kinds.
  const matchesRequestAnswer = (answer: InteractionAnswer) =>
    answer.kind === request()?.kind ||
    (answer.kind === 'system_permission_cancel' && !!systemPermissionRequest()) ||
    ((answer.kind === 'human_handover_confirm' || answer.kind === 'human_handover_cancel') &&
      !!humanHandoverRequest());
  const sameRecord = (value: InteractionRecord | null | undefined) =>
    value?.execution.sessionId === sessionId && value?.requestId === requestId;
  const ownsAction = (owner: InteractionOwner) =>
    alive && owner.sessionId === sessionId && owner.requestId === requestId;
  const questionIdentity = () => {
    const current = questionRequest();
    return current ? JSON.stringify(current.questions) : null;
  };
  const responseIdentity = () =>
    sessionApprovalRequest() ||
    approvalRequest() ||
    formRequest() ||
    capabilityRequest() ||
    systemPermissionRequest() ||
    humanHandoverRequest()
      ? JSON.stringify(request())
      : null;
  const form = () => formSubmission(formRequest()?.fields ?? [], formDrafts());
  const changeForm = (
    choice: InteractionOwner & {
      requestJSON: string | null;
      index: number;
      change: Partial<FormDraft>;
    },
  ) => {
    if (
      !ownsAction(choice) ||
      blocked() ||
      !formRequest() ||
      choice.requestJSON !== responseIdentity() ||
      !formRequest()!.fields[choice.index]
    )
      return;
    formDrafts.update((current) =>
      current.map((draft, index) =>
        index === choice.index ? { ...draft, ...choice.change } : draft,
      ),
    );
  };
  const formAction = (index: number, change: Partial<FormDraft>) =>
    inputAction(changeForm, {
      sessionId,
      requestId,
      requestJSON: responseIdentity(),
      index,
      change,
    });
  const editForm = (index: number, requestJSON: string, value: string) =>
    changeForm({ sessionId, requestId, requestJSON, index, change: { value } });
  const sourceIdentity = (
    original: ApprovalSource | InteractionRequest | null | undefined = detailRequest(),
  ) =>
    original?.kind === 'service_approval'
      ? JSON.stringify({
          sessionId: detailSessionId(),
          kind: original.kind,
          through: original.through,
          toolUseId: original.toolUseId,
          toolName: original.toolName,
        })
      : null;
  const originalPending = async () => {
    if (root) return false;
    const matches = (original: any) =>
      original.method === 'respond' &&
      original.sessionId === sessionId &&
      original.correlation?.requestId === requestId;
    for (const original of (await host.pendingControls()).filter(matches)) {
      try {
        await host.recoverControl(original.id);
      } catch (reason) {
        console.warn('Answer status lookup failed:', reason);
      }
    }
    return (await host.pendingControls()).some(matches);
  };
  const blocked = () =>
    !alive ||
    confirming() ||
    phase() !== 'idle' ||
    uncertain() ||
    !pending() ||
    !!record()?.outcome;
  const completeArguments = () =>
    argumentTotal() !== null && interactionBytes(argumentsText()) === argumentTotal();
  const questionCount = () => questionRequest()?.questions.length ?? 0;
  const questionStep = () => clampQuestionStep(activeQuestion(), questionCount());
  const currentQuestion = () => questionRequest()?.questions[questionStep()] ?? null;
  const currentAnswer = () => answers()[questionStep()];
  const otherSelected = () =>
    Boolean(currentAnswer()?.other && isQuestionAnswerReady(currentAnswer()));
  const answeredCount = () => answers().filter(isQuestionAnswerReady).length;
  const questionReady = () =>
    questionRequest() !== null &&
    answers().length === questionCount() &&
    answeredCount() === questionCount();
  const findNextQuestionStep = (from: number, list: readonly QuestionAnswerDraft[]) =>
    nextQuestionStep(from, questionCount(), list);
  const needsRefresh = () => Boolean(record() && !record()!.outcome && !pending() && !loading());
  const showPermissionScope = () =>
    !record()?.outcome && Boolean(permissionsRequest()) && !sessionApprovalRequest();
  const permissionScopeOptions = (): readonly SegmentedOption<PermissionScope>[] => {
    const durations: readonly PermissionScope[] =
      permissionsRequest()?.toolUseId === null ? ['run', 'session'] : ['once', 'run', 'session'];
    return durations.map((duration) => ({
      value: duration,
      label:
        duration === 'once'
          ? tr('This call')
          : duration === 'run'
            ? tr('This run')
            : tr('This session'),
      testID: `approval-grant-scope-${duration}`,
    }));
  };
  const hasFooterActions = () =>
    !record()?.outcome &&
    !compactQuestion() &&
    Boolean(
      formRequest() ||
        sessionApprovalRequest() ||
        approvalRequest() ||
        permissionsRequest() ||
        humanHandoverRequest() ||
        (capabilityRequest() && computerCapability(capabilityRequest()!)),
    );
  const choose = (
    index: number,
    value: string | null | undefined,
    other = false,
    autoAdvance = false,
  ) => {
    if (blocked()) return;
    const next = answers().map((part, i) => (i === index ? { other, value } : part));
    answers.set(next);
    if (autoAdvance && questionCount() > 1) {
      const target = findNextQuestionStep(index, next);
      if (target !== index) activeQuestion.set(target);
    }
  };
  const chooseRendered = (
    choice: InteractionOwner & {
      index: number;
      questionJSON: string;
      value: string | null;
      other: boolean;
      autoAdvance?: boolean;
    },
  ) => {
    if (
      !ownsAction(choice) ||
      !questionRequest() ||
      JSON.stringify(questionRequest()!.questions[choice.index]) !== choice.questionJSON
    )
      return;
    choose(choice.index, choice.value, choice.other, Boolean(choice.autoAdvance));
  };
  const chooseScope = (choice: InteractionOwner & { value: PermissionScope }) => {
    if (
      !ownsAction(choice) ||
      blocked() ||
      !permissionsRequest() ||
      (choice.value === 'once' && permissionsRequest()!.toolUseId === null)
    )
      return;
    scope.set(choice.value);
  };
  const readArguments = async (original: ApprovalSource | null = approvalRequest()) => {
    if (
      !alive ||
      argumentBusy() ||
      completeArguments() ||
      original?.kind !== 'service_approval' ||
      sourceIdentity(original) !== sourceIdentity()
    )
      return;
    argumentBusy.set(true);
    argumentError.set('');
    const offset = interactionBytes(argumentsText());
    try {
      const page = await query('agent', 'source', {
        sessionId: detailSessionId(),
        through: original.through,
        source: { kind: 'tool_use', toolUseId: original.toolUseId },
        field: 'arguments',
        position: offset === 0 ? { kind: 'start' } : { kind: 'after', offset },
      });
      if (!alive || sourceIdentity(original) !== sourceIdentity()) return;
      const source = page.source,
        call = source?.tool?.call;
      const equalPosition = (
        a: HistoryRowAddress | null | undefined,
        b: HistoryRowAddress | null | undefined,
      ) => !!a && !!b && sameHistoryRow(a, b);
      const end = offset + interactionBytes(source?.text ?? '');
      if (
        page.kind !== 'ready' ||
        page.through !== original.through ||
        source?.field !== 'arguments' ||
        source.format !== 'json' ||
        source.path != null ||
        source.offset !== offset ||
        source.tool?.toolUseId !== original.toolUseId ||
        !call ||
        call.name !== original.toolName ||
        !equalPosition(source.position, call.position) ||
        (argumentPosition && !equalPosition(source.position, argumentPosition)) ||
        (argumentTotal() !== null && source.totalBytes !== argumentTotal()) ||
        end > source.totalBytes ||
        (end === offset && end !== source.totalBytes)
      ) {
        throw new UiError(
          'The original call arguments could not be verified. Allow remains disabled.',
        );
      }
      argumentPosition = source.position;
      argumentTotal.set(source.totalBytes);
      argumentsText.set(argumentsText() + source.text);
    } catch (reason) {
      if (alive) argumentError.set(errorText(reason, 'Could not read the tool details.'));
    } finally {
      if (alive) {
        argumentBusy.set(false);
        if (!completeArguments() && !argumentError()) void readArguments(original);
      }
    }
  };
  const readRenderedArguments = (owner: InteractionOwner & { sourceJSON: string | null }) => {
    if (!ownsAction(owner) || owner.sourceJSON === null || owner.sourceJSON !== sourceIdentity())
      return;
    void readArguments(JSON.parse(owner.sourceJSON));
  };
  const refresh = async () => {
    if (!alive || phase() !== 'idle') return;
    phase.set('refreshing');
    error.set('');
    try {
      const unresolved = await originalPending();
      const [canonical, list] = await Promise.all([
        query('agent', 'interaction', { sessionId, requestId }),
        query('agent', 'pendingInteractions', { sessionId }),
      ]);
      if (!alive) return;
      if (!sameRecord(canonical)) throw new UiError('The Host returned a different request.');
      child.set(null);
      childTitle.set('');
      if (canonical.request.kind === 'session_approval' && !canonical.outcome) {
        const target = canonical.request;
        const [original, observed] = await Promise.all([
          query('agent', 'interaction', {
            sessionId: target.sessionId,
            requestId: target.requestId,
          }),
          query('agent', 'observe', { sessionId: target.sessionId }),
        ]);
        if (!alive) return;
        if (
          !original ||
          original.execution.sessionId !== target.sessionId ||
          original.requestId !== target.requestId ||
          observed.session.id !== target.sessionId
        )
          throw new UiError('The Host returned a different child request.');
        child.set(original);
        childTitle.set(observed.session.title || tr('Untitled conversation'));
      }
      record.set(canonical);
      uncertain.set(unresolved);
      pending.set(list.entries.some((entry) => entry.requestId === requestId));
      if (
        canonical.request.kind === 'permissions' &&
        canonical.request.toolUseId === null &&
        scope() === 'once'
      )
        scope.set('run');
      if (canonical.request.kind === 'question' && answers().length === 0) {
        answers.set(canonical.request.questions.map(() => ({ other: false, value: undefined })));
      }
      if (
        canonical.request.kind === 'form' &&
        !canonical.outcome &&
        originalForm !== JSON.stringify(canonical.request)
      ) {
        originalForm = JSON.stringify(canonical.request);
        formDrafts.set(initialForm(canonical.request.fields));
      }
      if (canonical.request.kind === 'form' && canonical.outcome) formDrafts.set([]);
      if (approvalRequest() && !canonical.outcome) void readArguments(approvalRequest());
    } catch (reason) {
      if (alive) {
        uncertain.set(true);
        error.set(errorText(reason, 'Could not submit the answer.'));
      }
    } finally {
      if (alive) phase.set('idle');
    }
  };
  createPendingRecovery({
    pending: () => uncertain(),
    blocked: () => phase() !== 'idle' || confirming(),
    recover: refresh,
  });
  const skipQuestionStep = (owner: InteractionOwner & { questionsJSON: string | null }) => {
    if (!ownsAction(owner) || blocked() || owner.questionsJSON !== questionIdentity()) return;
    choose(questionStep(), null, false, true);
  };
  const respond = async (answer: InteractionAnswer) => {
    if (blocked() || !matchesRequestAnswer(answer)) return;
    phase.set('responding');
    error.set('');
    try {
      const result = await control('respond', { sessionId, requestId, answer });
      if (!alive) return;
      if (result?.kind === 'recorded' && sameRecord(result.record) && result.record.outcome) {
        // This is the canonical winner, which can differ from our answer.
        record.set(result.record);
        pending.set(false);
        if (result.record.request.kind === 'form') formDrafts.set([]);
      } else if (result?.kind === 'rejected') {
        error.set(
          uiMessage('Answer was not accepted: {reason}. Refresh the request before trying again.', {
            reason: result.reason,
          }),
        );
        pending.set(false);
      } else {
        uncertain.set(true);
      }
    } catch (reason) {
      if (root) {
        if (alive) {
          uncertain.set(true);
          error.set(errorText(reason, 'Could not submit the answer.'));
        }
        return;
      }
      let unresolved = true;
      try {
        unresolved = await originalPending();
      } catch (lookupError) {
        console.warn('Answer status lookup failed:', lookupError);
      }
      if (alive) {
        uncertain.set(unresolved);
        if (!unresolved) error.set(errorText(reason, 'Could not submit the answer.'));
      }
    } finally {
      if (alive) phase.set('idle');
    }
  };
  const submissionAnswer = (): InteractionAnswer | null => {
    const current = request();
    if (!current) return null;
    if (current.kind === 'session_approval') {
      return sessionApprovalReady() ? { kind: 'session_approval', decision: 'allow' } : null;
    } else if (current.kind === 'service_approval') {
      if (completeArguments() && !argumentBusy() && !argumentError())
        return { kind: current.kind, decision: 'allow' };
    } else if (current.kind === 'permissions') {
      if (scope() === 'once' && current.toolUseId === null) return null;
      return {
        kind: current.kind,
        decision: { decision: 'allow', scope: scope(), permissions: current.request.permissions },
      };
    } else if (current.kind === 'question') {
      if (questionReady())
        return { kind: 'question', answers: answers().map((part) => part.value as string | null) };
    } else if (current.kind === 'form') {
      return form().answer;
    } else if (current.kind === 'client_capability' && computerCapability(current)) {
      return { kind: 'client_capability', decision: 'allow' };
    } else if (current.kind === 'human_handover') {
      return { kind: 'human_handover_confirm' };
    }
    return null;
  };
  const submit = () => {
    if (blocked()) return;
    if (request()?.kind === 'question' && !questionReady()) {
      error.set(uiMessage('Answer every question or explicitly choose Skip.'));
      return;
    }
    if (request()?.kind === 'form' && !form().answer) {
      error.set(uiMessage('Complete the included fields before submitting.'));
      return;
    }
    const answer = submissionAnswer();
    if (answer) void respond(answer);
  };
  const denialAnswer = (): InteractionAnswer | null => {
    const kind = request()?.kind;
    if (kind === 'service_approval' || kind === 'session_approval')
      return { kind, decision: 'deny' };
    if (kind === 'permissions') return { kind, decision: { decision: 'deny' } };
    if (kind === 'form') return { kind, action: 'decline' };
    if (kind === 'client_capability' && computerCapability(capabilityRequest()!))
      return { kind, decision: 'deny' };
    if (kind === 'human_handover') return { kind: 'human_handover_cancel' };
    return null;
  };
  const deny = () => {
    const answer = denialAnswer();
    if (answer) void respond(answer);
  };
  const respondRendered = (
    rendered: InteractionOwner & {
      answerJSON: string;
      questionsJSON: string | null;
      sourceJSON: string | null;
      requestJSON: string | null;
    },
  ) => {
    if (!ownsAction(rendered) || blocked()) return;
    const answer = JSON.parse(rendered.answerJSON) as InteractionAnswer | null;
    if (!answer || !matchesRequestAnswer(answer)) return;
    if (answer.kind === 'question' && rendered.questionsJSON !== questionIdentity()) return;
    if (answer.kind === 'service_approval' && rendered.sourceJSON !== sourceIdentity()) return;
    if (
      [
        'session_approval',
        'service_approval',
        'form',
        'client_capability',
        'system_permission_cancel',
        'human_handover_confirm',
        'human_handover_cancel',
      ].includes(answer.kind) &&
      rendered.requestJSON !== responseIdentity()
    )
      return;
    if (
      ((answer.kind === 'session_approval' && answer.decision === 'allow') ||
        answer.kind === 'question' ||
        (answer.kind === 'permissions' && answer.decision.decision === 'allow') ||
        (answer.kind === 'form' && answer.action === 'accept') ||
        (answer.kind === 'client_capability' && answer.decision === 'allow') ||
        (answer.kind === 'service_approval' && answer.decision === 'allow') ||
        answer.kind === 'human_handover_confirm') &&
      rendered.answerJSON !== JSON.stringify(submissionAnswer())
    )
      return;
    // Current state can reject a stale answer; only the presented answer is sent.
    void respond(answer);
  };
  const answerBinding = (answer: InteractionAnswer | null) =>
    inputAction(respondRendered, {
      sessionId,
      requestId,
      answerJSON: JSON.stringify(answer),
      questionsJSON: questionIdentity(),
      sourceJSON: sourceIdentity(),
      requestJSON: responseIdentity(),
    });
  const focused = signal(false);
  effect(() => {
    if (!focused() || hasOpenModalSurface()) return;
    cleanup(keymap.bind('mod+enter', submit, { when: 'always' }));
    cleanup(keymap.bind('mod+r', () => void refresh(), { when: 'always' }));
    cleanup(keymap.bind('d', deny, { when: 'notEditing' }));
    cleanup(
      keymap.bind(
        'escape',
        () => {
          if (alive) focusComposer();
        },
        { when: 'always' },
      ),
    );
  });
  // Start once after construction, without tracking refresh's loading guards
  // as effect dependencies (which would create a request loop).
  effect(() => {
    void Promise.resolve().then(() => {
      if (alive) void refresh();
    });
  });
  const title = () => {
    const current = request();
    return current
      ? {
          session_approval: tr('Review child decision'),
          service_approval: settingsChanges()
            ? tr('Review settings changes')
            : quickToolsChanges()
              ? tr('Review quick tools changes')
              : tr('Review tool call'),
          permissions: tr('Review additional access'),
          question: tr('A question for you'),
          form: tr('Form request'),
          client_capability: tr('Capability request'),
          historical: tr('Review request'),
          system_permission: tr('System permission request'),
          human_handover: tr('Waiting for input'),
        }[current.kind]
      : tr('Review request');
  };
  const enter = createRiseMotion({ distance: 16, durationMs: 320, initialVisible: false });
  enter.play();
  const compactQuestion = () =>
    request()?.kind === 'question' && !record()?.outcome && currentQuestion() !== null;
  const questionPrimaryAction = () => {
    const busyLabel = tr('Recording answer…');
    if (questionReady()) {
      return {
        disabled: blocked(),
        label: busy() ? busyLabel : tr('Submit answers'),
        accessibilityLabel: tr('Submit answers'),
        tooltip: shortcut(tr('Submit answers'), 'mod+enter'),
        run: () => {
          if (!blocked()) submit();
        },
      };
    }
    const nextStep = findUnansweredQuestionStep(questionStep(), questionCount(), answers());
    if (nextStep !== null) {
      const canAdvance = !blocked() && isQuestionAnswerReady(currentAnswer());
      return {
        disabled: !canAdvance,
        label: tr('Next'),
        accessibilityLabel: tr('Next'),
        tooltip: undefined as string | undefined,
        run: () => {
          if (!blocked() && isQuestionAnswerReady(currentAnswer())) {
            activeQuestion.set(nextStep);
          }
        },
      };
    }
    return {
      disabled: true,
      label: busy() ? busyLabel : tr('Submit answers'),
      accessibilityLabel: tr('Submit answers'),
      tooltip: shortcut(tr('Submit answers'), 'mod+enter'),
      run: () => {},
    };
  };
  effect(() => {
    questionIdentity();
    activeQuestion.set(0);
  });
  return (
    <View
      focusable
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      accessibilityLabel={tr('Pending request')}
      style={{
        minHeight: 0,
        flexShrink: 1,
        paddingBottom: compactQuestion() ? 6 : 8,
        opacity: enter.opacity,
        transform: [{ translateY: enter.translateY }],
      }}
    >
      <View
        style={{
          minHeight: 0,
          flexShrink: 1,
          ...resolveSheetStyle(useResolvedTheme(), { radius: compactQuestion() ? 24 : 16 }),
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: compactQuestion() ? 'flex-start' : 'center',
            gap: compactQuestion() ? 10 : 8,
            paddingLeft: 16,
            paddingRight: compactQuestion() ? 14 : 16,
            paddingTop: 12,
            paddingBottom: compactQuestion() ? 4 : 12,
            borderBottomWidth: compactQuestion() ? 0 : 1,
            borderBottomColor: useResolvedTheme().colors.lineSoft,
            flexShrink: 0,
          }}
        >
          <If
            when={compactQuestion()}
            else={
              <AgentLoader
                state={() => 'waiting'}
                size={18}
                surface={() => useResolvedTheme().surfaces.group.background}
                nudgeY={0}
              />
            }
          >
            <View
              style={{
                width: 20,
                height: 20,
                marginTop: 2,
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
              }}
            >
              <Icon name="ask" size={16} color={useResolvedTheme().colors.muted} />
            </View>
          </If>
          <If
            when={compactQuestion()}
            else={
              <Text
                style={[
                  {
                    ...bodyTextStyle(),
                    flex: 1,
                    minWidth: 0,
                    color: useResolvedTheme().colors.text,
                    fontWeight: FONT_WEIGHTS.semibold,
                  },
                  { userSelect: 'text' },
                ]}
              >
                {title()}
              </Text>
            }
          >
            <Scroll style={{ flex: 1, minWidth: 0, maxHeight: 96 }}>
              <Text
                style={[
                  {
                    ...bodyTextStyle(),
                    color: useResolvedTheme().colors.text,
                    fontWeight: FONT_WEIGHTS.medium,
                  },
                  { userSelect: 'text' },
                ]}
              >
                {currentQuestion()!.question}
              </Text>
            </Scroll>
          </If>
          <If when={compactQuestion() && questionCount() > 1}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 2,
                marginTop: 1,
                flexShrink: 0,
              }}
            >
              <Button
                emphasis="subtle"
                surface="sheet"
                accessibilityLabel={tr('Previous')}
                disabled={blocked() || questionStep() <= 0}
                onPress={() => activeQuestion.set(Math.max(0, questionStep() - 1))}
                style={{
                  width: 22,
                  minHeight: 22,
                  height: 22,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 6),
                  alignItems: 'center',
                  justifyContent: 'center',
                  backgroundColor: 'transparent',
                }}
                focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
                disabledStyle={resolveDisabledStyle(useResolvedTheme())}
              >
                <Icon
                  name="back"
                  size={14}
                  color={
                    questionStep() <= 0
                      ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').muted
                      : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').secondary
                  }
                />
              </Button>
              <View
                style={{
                  height: 22,
                  paddingHorizontal: 2,
                  justifyContent: 'center',
                  alignItems: 'center',
                }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.small,
                    lineHeight: 16,
                    color: useResolvedTheme().colors.muted,
                    fontWeight: FONT_WEIGHTS.medium,
                  }}
                >
                  {`${questionStep() + 1}/${questionCount()}`}
                </Text>
              </View>
              <Button
                emphasis="subtle"
                surface="sheet"
                accessibilityLabel={tr('Next')}
                disabled={blocked() || questionStep() >= questionCount() - 1}
                onPress={() =>
                  activeQuestion.set(Math.min(questionCount() - 1, questionStep() + 1))
                }
                style={{
                  width: 22,
                  minHeight: 22,
                  height: 22,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 6),
                  alignItems: 'center',
                  justifyContent: 'center',
                  backgroundColor: 'transparent',
                }}
                focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
                disabledStyle={resolveDisabledStyle(useResolvedTheme())}
              >
                <Icon
                  name="right"
                  size={14}
                  color={
                    questionStep() >= questionCount() - 1
                      ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').muted
                      : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').secondary
                  }
                />
              </Button>
            </View>
          </If>
        </View>
        <Scroll
          testID="interaction-request-scroll"
          accessibilityLabel={tr('Request content')}
          style={{ flexShrink: 1, minHeight: 0, maxHeight: compactQuestion() ? 240 : 336 }}
          contentStyle={{
            paddingHorizontal: compactQuestion() ? 8 : 16,
            paddingTop: compactQuestion() ? 2 : 16,
            paddingBottom: compactQuestion() ? 4 : 16,
            gap: compactQuestion() ? 4 : 16,
          }}
        >
          <If when={!record()}>
            <Text style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.muted }}>
              {loading() ? tr('Reading the original request…') : tr('Request not available.')}
            </Text>
          </If>
          <If
            when={record()?.outcome}
            else={
              <View style={{ gap: 16 }}>
                <If when={sessionApprovalRequest()}>
                  <InteractionAction
                    label={childTitle() || tr('Child conversation')}
                    disabled={!child() || !openBeside}
                    onPress={inputAction(
                      (target: { sessionId: string }) => {
                        if (alive && target.sessionId === sessionApprovalRequest()?.sessionId)
                          openBeside?.(target.sessionId);
                      },
                      { sessionId: sessionApprovalRequest()!.sessionId },
                    )}
                  />
                  <Text style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.secondary }}>
                    {tr('Approve only the proposed child decision shown below.')}
                  </Text>
                </If>
                <If when={sessionApprovalRequest() && child()}>
                  <SessionApprovalRequest
                    child={child()!}
                    answer={sessionApprovalRequest()!.answer}
                  />
                </If>
                <If when={detailRequest()?.kind === 'service_approval'}>
                  <View style={{ gap: 4 }}>
                    <Text
                      style={[
                        {
                          ...bodyTextStyle(),
                          color: useResolvedTheme().colors.text,
                          fontWeight: FONT_WEIGHTS.medium,
                        },
                        { userSelect: 'text' },
                      ]}
                    >
                      {approvalRequest()?.toolName}
                    </Text>
                    <If when={!settingsChanges() && !quickToolsChanges()}>
                      <Text
                        style={[
                          { ...codeTextStyle(), color: useResolvedTheme().colors.muted },
                          { userSelect: 'text' },
                        ]}
                      >
                        {`${approvalRequest()?.service}.${approvalRequest()?.method}`}
                      </Text>
                    </If>
                  </View>
                  <If when={settingsChanges()}>
                    <View
                      style={{
                        gap: 8,
                        padding: 12,
                        backgroundColor: useResolvedTheme().surfaces.panel.background,
                        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 8),
                      }}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(useResolvedTheme()),
                          color: useResolvedTheme().colors.muted,
                        }}
                      >
                        {tr('Proposed changes')}
                      </Text>
                      <View style={{ gap: 8 }}>
                        <Each of={settingsChanges() ?? []} key={(item) => item.field}>
                          {(item) => (
                            <View style={{ gap: 2, minWidth: 0 }}>
                              <Text
                                style={[
                                  {
                                    ...codeTextStyle(),
                                    color: useResolvedTheme().colors.text,
                                    fontWeight: FONT_WEIGHTS.medium,
                                    flexShrink: 1,
                                    maxWidth: '100%',
                                  },
                                  { userSelect: 'text' },
                                ]}
                              >
                                {item().field}
                              </Text>
                              <View
                                style={{
                                  flexDirection: 'row',
                                  flexWrap: 'wrap',
                                  alignItems: 'center',
                                  gap: 6,
                                  minWidth: 0,
                                }}
                              >
                                <Text
                                  style={[
                                    {
                                      ...codeTextStyle(),
                                      color: useResolvedTheme().colors.muted,
                                      flexShrink: 1,
                                      maxWidth: '100%',
                                    },
                                    { userSelect: 'text' },
                                  ]}
                                >
                                  {item().before}
                                </Text>
                                <Text
                                  style={{
                                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                                    color: useResolvedTheme().colors.muted,
                                  }}
                                >
                                  →
                                </Text>
                                <Text
                                  style={[
                                    {
                                      ...codeTextStyle(),
                                      color: useResolvedTheme().colors.text,
                                      fontWeight: FONT_WEIGHTS.medium,
                                      flexShrink: 1,
                                      maxWidth: '100%',
                                    },
                                    { userSelect: 'text' },
                                  ]}
                                >
                                  {item().after}
                                </Text>
                              </View>
                            </View>
                          )}
                        </Each>
                      </View>
                    </View>
                  </If>
                  <If when={quickToolsChanges()}>
                    <View
                      style={{
                        gap: 8,
                        padding: 12,
                        backgroundColor: useResolvedTheme().surfaces.panel.background,
                        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 8),
                      }}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(useResolvedTheme()),
                          color: useResolvedTheme().colors.muted,
                        }}
                      >
                        {tr('Proposed changes')}
                      </Text>
                      <View style={{ gap: 10 }}>
                        <Each of={quickToolsChanges() ?? []} key={(item) => item.field}>
                          {(item) => (
                            <View style={{ gap: 3, minWidth: 0 }}>
                              <Text
                                style={[
                                  {
                                    ...bodyTextStyle(),
                                    color: useResolvedTheme().colors.text,
                                    fontWeight: FONT_WEIGHTS.medium,
                                    flexShrink: 1,
                                    maxWidth: '100%',
                                  },
                                  { userSelect: 'text' },
                                ]}
                              >
                                {item().label}
                              </Text>
                              <View
                                style={{
                                  flexDirection: 'row',
                                  flexWrap: 'wrap',
                                  alignItems: 'center',
                                  gap: 6,
                                  minWidth: 0,
                                }}
                              >
                                <If when={item().swatchBefore}>
                                  <View
                                    style={{
                                      width: 12,
                                      height: 12,
                                      borderRadius: resolveThemeNominalRadius(
                                        useResolvedTheme(),
                                        999,
                                      ),
                                      backgroundColor: item().swatchBefore,
                                      borderWidth: 1,
                                      borderColor: useResolvedTheme().colors.secondary,
                                    }}
                                  />
                                </If>
                                <Text
                                  style={[
                                    {
                                      ...codeTextStyle(),
                                      color: useResolvedTheme().colors.muted,
                                      flexShrink: 1,
                                      maxWidth: '100%',
                                    },
                                    { userSelect: 'text' },
                                  ]}
                                >
                                  {item().before}
                                </Text>
                                <Text
                                  style={{
                                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                                    color: useResolvedTheme().colors.muted,
                                  }}
                                >
                                  →
                                </Text>
                                <If when={item().swatchAfter}>
                                  <View
                                    style={{
                                      width: 12,
                                      height: 12,
                                      borderRadius: resolveThemeNominalRadius(
                                        useResolvedTheme(),
                                        999,
                                      ),
                                      backgroundColor: item().swatchAfter,
                                      borderWidth: 1,
                                      borderColor: useResolvedTheme().colors.secondary,
                                    }}
                                  />
                                </If>
                                <Text
                                  style={[
                                    {
                                      ...codeTextStyle(),
                                      color: useResolvedTheme().colors.text,
                                      fontWeight: FONT_WEIGHTS.medium,
                                      flexShrink: 1,
                                      maxWidth: '100%',
                                    },
                                    { userSelect: 'text' },
                                  ]}
                                >
                                  {item().after}
                                </Text>
                              </View>
                            </View>
                          )}
                        </Each>
                      </View>
                    </View>
                    <If when={!record()?.outcome && quickToolsTargetState() !== 'ready'}>
                      <Text
                        style={{
                          ...bodyTextStyle(),
                          color:
                            quickToolsTargetState() === 'reconnecting'
                              ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet')
                                  .warning
                              : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet')
                                  .secondary,
                        }}
                      >
                        {quickToolsTargetState() === 'reconnecting'
                          ? tr('Waiting for the desktop app to reconnect…')
                          : quickToolsTargetState() === 'other_desktop'
                            ? tr('This request targets another desktop device.')
                            : tr('This request targets a connected Maka desktop device.')}
                      </Text>
                    </If>
                  </If>
                  <Text style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.secondary }}>
                    {tr(
                      'Approve this original call only. This does not grant access to future calls.',
                    )}
                  </Text>
                  <View
                    style={{
                      gap: 8,
                      padding: 12,
                      backgroundColor: useResolvedTheme().surfaces.panel.background,
                      borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 8),
                    }}
                  >
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(useResolvedTheme()),
                        color: useResolvedTheme().colors.muted,
                      }}
                    >
                      {tr('Original arguments')}
                    </Text>
                    <Text
                      style={[
                        { ...codeTextStyle(), color: useResolvedTheme().colors.text },
                        { userSelect: 'text' },
                      ]}
                    >
                      {argumentsText()}
                    </Text>
                  </View>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(useResolvedTheme()),
                      color: useResolvedTheme().colors.muted,
                    }}
                  >
                    {completeArguments()
                      ? tr('Complete original arguments loaded.')
                      : tr('{loaded} of {total} argument bytes loaded. Read all before allowing.', {
                          loaded: interactionBytes(argumentsText()),
                          total: argumentTotal() ?? '?',
                        })}
                  </Text>
                  <If when={argumentError()}>
                    <InteractionAction
                      label={tr('Retry original arguments')}
                      icon="refresh"
                      disabled={argumentBusy()}
                      onPress={inputAction(readRenderedArguments, {
                        sessionId,
                        requestId,
                        sourceJSON: sourceIdentity(),
                      })}
                    />
                    <Text
                      style={{
                        ...bodyTextStyle(),
                        color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet')
                          .danger,
                      }}
                    >
                      {argumentError()}
                    </Text>
                  </If>
                </If>
                <If when={detailRequest()?.kind === 'permissions'}>
                  <Text
                    style={[
                      { ...bodyTextStyle(), color: useResolvedTheme().colors.text },
                      { userSelect: 'text' },
                    ]}
                  >
                    {permissionsRequest()?.request.reason}
                  </Text>
                  <If when={permissionsRequest()?.request.command}>
                    <View
                      style={{
                        gap: 8,
                        padding: 12,
                        backgroundColor: useResolvedTheme().surfaces.panel.background,
                        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 8),
                      }}
                    >
                      <Text
                        style={[
                          { ...codeTextStyle(), color: useResolvedTheme().colors.text },
                          { userSelect: 'text' },
                        ]}
                      >
                        {permissionsRequest()?.request.command?.command}
                      </Text>
                      <Text
                        style={[
                          {
                            ...resolveSecondaryTextStyle(useResolvedTheme()),
                            color: useResolvedTheme().colors.muted,
                          },
                          { userSelect: 'text' },
                        ]}
                      >
                        {tr('Working directory: {path}', {
                          path: permissionsRequest()?.request.command?.cwd ?? '',
                        })}
                      </Text>
                    </View>
                  </If>
                  <View style={{ gap: 8 }}>
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(useResolvedTheme()),
                        color: useResolvedTheme().colors.muted,
                      }}
                    >
                      {tr('Requested access')}
                    </Text>
                    <Text
                      style={[
                        { ...bodyTextStyle(), color: useResolvedTheme().colors.text },
                        { userSelect: 'text' },
                      ]}
                    >
                      {permissionsRequest()
                        ? interactionPermissions(permissionsRequest()!.request.permissions)
                        : ''}
                    </Text>
                  </View>
                </If>
                <If when={request()?.kind === 'question' && currentQuestion() !== null}>
                  <View style={{ gap: 2 }}>
                    <Each of={currentQuestion()!.options} key="index">
                      {(option, optionIndex) => {
                        const selected = () =>
                          !currentAnswer()?.other && currentAnswer()?.value === option().label;
                        const selectedBg = () =>
                          layeredSelected(useResolvedTheme().surfaces.group.background);
                        const optionColors = () =>
                          resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet', {
                            includeSelected: true,
                            backdrop: selected() ? selectedBg() : undefined,
                          });
                        const badgeTextColor = () => {
                          const t = useResolvedTheme();
                          return selected()
                            ? resolveOnSolidColor(t.colors.accent, t).foreground
                            : resolveInteractiveSurfaceTextColors(t, 'sheet', {
                                backdrop: t.colors.raised,
                              }).muted;
                        };
                        return (
                          <Button
                            emphasis="subtle"
                            surface="sheet"
                            backdrop={selected() ? selectedBg() : undefined}
                            accessibilityLabel={`${option().label} · ${questionStep() + 1}. ${currentQuestion()!.question}`}
                            disabled={blocked()}
                            selected={selected()}
                            onPress={inputAction(chooseRendered, {
                              sessionId,
                              requestId,
                              index: questionStep(),
                              questionJSON: JSON.stringify(currentQuestion()!),
                              value: option().label,
                              other: false,
                              autoAdvance: true,
                            })}
                            style={{
                              alignSelf: 'stretch',
                              flexDirection: 'row',
                              alignItems: 'flex-start',
                              justifyContent: 'flex-start',
                              gap: 10,
                              paddingHorizontal: 8,
                              paddingVertical: 6,
                              borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 10),
                              backgroundColor: selected() ? selectedBg() : 'transparent',
                            }}
                            hoverStyle={{ backgroundColor: optionColors().hoverBg }}
                            activeStyle={{ backgroundColor: optionColors().pressBg }}
                            focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
                            disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                          >
                            <View
                              style={{
                                width: 20,
                                height: 20,
                                marginTop: 2,
                                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 6),
                                backgroundColor: selected()
                                  ? useResolvedTheme().colors.accent
                                  : useResolvedTheme().colors.raised,
                                alignItems: 'center',
                                justifyContent: 'center',
                                flexShrink: 0,
                              }}
                            >
                              <Text
                                style={{
                                  fontSize: FONT_SIZES.caption,
                                  lineHeight: 16,
                                  fontWeight: FONT_WEIGHTS.medium,
                                  color: badgeTextColor(),
                                  fontVariant: ['tabular-nums'],
                                }}
                              >
                                {String(optionIndex() + 1)}
                              </Text>
                            </View>
                            <View
                              style={[
                                { flex: 1, minWidth: 0, gap: 2, marginTop: -1 },
                                { pointerEvents: 'none' },
                              ]}
                            >
                              <Text
                                style={{
                                  fontSize: FONT_SIZES.body,
                                  lineHeight: 20,
                                  fontWeight: selected()
                                    ? FONT_WEIGHTS.medium
                                    : FONT_WEIGHTS.regular,
                                  color: blocked() ? optionColors().muted : optionColors().text,
                                }}
                              >
                                {option().label}
                              </Text>
                              <If when={option().description}>
                                <Text
                                  style={{
                                    fontSize: FONT_SIZES.secondary,
                                    lineHeight: 16,
                                    color: optionColors().muted,
                                  }}
                                >
                                  {option().description}
                                </Text>
                              </If>
                            </View>
                          </Button>
                        );
                      }}
                    </Each>
                  </View>
                </If>
                <If when={request()?.kind === 'form'}>
                  <FormRequest
                    request={formRequest()!}
                    drafts={formDrafts()}
                    problems={form().problems}
                    blocked={blocked()}
                    action={formAction}
                    edit={editForm}
                  />
                </If>
                <If when={request()?.kind === 'client_capability'}>
                  <CapabilityRequest request={capabilityRequest()!} sessionId={sessionId} />
                </If>
                <If when={systemPermissionRequest()}>
                  <SystemPermissionRequest
                    request={systemPermissionRequest()!}
                    sessionId={sessionId}
                    requestId={requestId}
                    disabled={blocked()}
                    onCancel={answerBinding({ kind: 'system_permission_cancel' })}
                    onOutcome={(outcome) => {
                      const current = record();
                      if (alive && sameRecord(current)) {
                        record.set({ ...current!, outcome });
                        pending.set(false);
                      }
                    }}
                  />
                </If>
                <If when={humanHandoverRequest()}>
                  <View testID="human-handover-body" style={{ gap: 10 }}>
                    <Text
                      testID="human-handover-reason"
                      style={[
                        {
                          ...bodyTextStyle(),
                          color: useResolvedTheme().colors.text,
                        },
                        { userSelect: 'text' },
                      ]}
                    >
                      {humanHandoverRequest()!.reason}
                    </Text>
                    <If when={Boolean(openTerminal)}>
                      <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                        <InteractionAction
                          testID="human-handover-open-terminal"
                          icon="terminal"
                          label={tr('Terminal')}
                          disabled={blocked()}
                          onPress={() => openTerminal?.(humanHandoverRequest()!.processRef)}
                        />
                      </View>
                    </If>
                  </View>
                </If>
              </View>
            }
          >
            <View style={{ gap: 8 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Icon name="check" color={useResolvedTheme().colors.accentText} />
                <Text
                  style={[
                    {
                      ...bodyTextStyle(),
                      flex: 1,
                      minWidth: 0,
                      color: useResolvedTheme().colors.text,
                      fontWeight: FONT_WEIGHTS.medium,
                    },
                    { userSelect: 'text' },
                  ]}
                >
                  {record()?.outcome
                    ? renderText(interactionOutcomeSummary(record()!.outcome!))
                    : ''}
                </Text>
              </View>
            </View>
          </If>
          <If when={error()}>
            <Text
              style={[
                {
                  ...bodyTextStyle(),
                  color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').danger,
                },
                { userSelect: 'text' },
              ]}
            >
              {error()}
            </Text>
          </If>
          <If when={uncertain() && !record()?.outcome && !error()}>
            <Text style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.muted }}>
              {tr('Checking whether your answer was received…')}
            </Text>
          </If>
          <If when={needsRefresh()}>
            <Text
              style={{
                ...bodyTextStyle(),
                color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet').warning,
              }}
            >
              {tr('This request is no longer pending. Refresh to see the result.')}
            </Text>
            <View style={{ flexDirection: 'row', justifyContent: 'flex-start' }}>
              <InteractionAction
                label={tr('Refresh status')}
                icon="refresh"
                disabled={phase() !== 'idle' || confirming()}
                tooltip={shortcut(tr('Refresh status'), 'mod+r')}
                onPress={() => void refresh()}
              />
            </View>
          </If>
        </Scroll>
        <If when={compactQuestion()}>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              alignItems: 'center',
              rowGap: 8,
              columnGap: 10,
              paddingLeft: 16,
              paddingRight: 12,
              paddingTop: 2,
              paddingBottom: 12,
              flexShrink: 0,
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 10,
                flexGrow: 1,
                flexShrink: 1,
                minWidth: 140,
              }}
            >
              <View
                style={{
                  width: 20,
                  height: 20,
                  borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 6),
                  backgroundColor: otherSelected()
                    ? useResolvedTheme().colors.accent
                    : useResolvedTheme().colors.raised,
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexShrink: 0,
                }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    lineHeight: 16,
                    fontWeight: FONT_WEIGHTS.medium,
                    color: otherSelected()
                      ? useResolvedTheme().colors.onAccent
                      : useResolvedTheme().colors.muted,
                  }}
                >
                  {String((currentQuestion()?.options.length ?? 0) + 1)}
                </Text>
              </View>
              <Input
                accessibilityLabel={tr('Other answer {number}', {
                  number: questionStep() + 1,
                })}
                value={currentAnswer()?.other ? String(currentAnswer()?.value ?? '') : ''}
                readonly={blocked()}
                placeholder={tr('Other answer')}
                onChange={({ value }) =>
                  value.length > 0
                    ? choose(questionStep(), value, true)
                    : choose(questionStep(), undefined, false)
                }
                onSubmit={() => {
                  const action = questionPrimaryAction();
                  if (action.disabled || !otherSelected()) return;
                  action.run();
                }}
                style={{
                  ...inputTextStyle(),
                  placeholderColor: useResolvedTheme().colors.muted,
                  flex: 1,
                  minWidth: 80,
                  height: 28,
                  paddingHorizontal: 0,
                  paddingVertical: 2,
                  color: useResolvedTheme().colors.text,
                  backgroundColor: 'transparent',
                }}
              />
            </View>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                alignItems: 'center',
                justifyContent: 'flex-end',
                gap: 6,
                marginLeft: 'auto',
                flexShrink: 0,
              }}
            >
              {(() => {
                const isSkipped = () => currentAnswer()?.value === null;
                const skipBg = () => layeredSelected(useResolvedTheme().surfaces.group.background);
                const skipColors = () =>
                  resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'sheet', {
                    includeSelected: true,
                    backdrop: isSkipped() ? skipBg() : undefined,
                  });
                const primaryRecipe = () =>
                  resolveButtonRecipe(useResolvedTheme(), {
                    emphasis: questionPrimaryAction().disabled ? 'default' : 'primary',
                    surface: 'sheet',
                    disabled: questionPrimaryAction().disabled,
                    fill: questionPrimaryAction().disabled
                      ? useResolvedTheme().colors.raised
                      : undefined,
                  });
                return (
                  <>
                    <Button
                      emphasis="subtle"
                      surface="sheet"
                      backdrop={isSkipped() ? skipBg() : undefined}
                      accessibilityLabel={`${tr('Skip')} · ${questionStep() + 1}. ${currentQuestion()!.question}`}
                      disabled={blocked()}
                      selected={isSkipped()}
                      onPress={inputAction(skipQuestionStep, {
                        sessionId,
                        requestId,
                        questionsJSON: questionIdentity(),
                      })}
                      style={{
                        minHeight: 28,
                        paddingHorizontal: 10,
                        paddingVertical: 4,
                        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 14),
                        alignItems: 'center',
                        justifyContent: 'center',
                        backgroundColor: isSkipped() ? skipBg() : 'transparent',
                      }}
                      hoverStyle={{ backgroundColor: skipColors().hoverBg }}
                      activeStyle={{ backgroundColor: skipColors().pressBg }}
                      focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
                      disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(useResolvedTheme()),
                          color: isSkipped() ? skipColors().accent : skipColors().muted,
                          fontWeight: FONT_WEIGHTS.medium,
                        }}
                      >
                        {tr('Skip')}
                      </Text>
                    </Button>
                    <Button
                      testID="question-primary-action"
                      emphasis={questionPrimaryAction().disabled ? 'default' : 'primary'}
                      surface="sheet"
                      fill={
                        questionPrimaryAction().disabled
                          ? useResolvedTheme().colors.raised
                          : undefined
                      }
                      accessibilityLabel={questionPrimaryAction().accessibilityLabel}
                      tooltip={
                        questionPrimaryAction().tooltip ? (
                          <Tooltip content={questionPrimaryAction().tooltip} />
                        ) : undefined
                      }
                      disabled={questionPrimaryAction().disabled}
                      onPress={() => questionPrimaryAction().run()}
                      style={{
                        minHeight: 28,
                        paddingHorizontal: 12,
                        paddingVertical: 4,
                        borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 14),
                        alignItems: 'center',
                        justifyContent: 'center',
                        backgroundColor: primaryRecipe().backgroundColor,
                      }}
                      hoverStyle={{ backgroundColor: primaryRecipe().hoverBackgroundColor }}
                      activeStyle={{ backgroundColor: primaryRecipe().pressBackgroundColor }}
                      focusVisibleStyle={resolveActionFocusStyle(useResolvedTheme())}
                      disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(useResolvedTheme()),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: primaryRecipe().foregroundColor,
                        }}
                      >
                        {questionPrimaryAction().label}
                      </Text>
                    </Button>
                  </>
                );
              })()}
            </View>
          </View>
        </If>
        <If when={hasFooterActions()}>
          <View
            testID="interaction-footer"
            style={{
              gap: showPermissionScope() ? 6 : 0,
              paddingHorizontal: 16,
              paddingTop: showPermissionScope() ? 10 : 12,
              paddingBottom: 12,
              borderTopWidth: 1,
              borderTopColor: useResolvedTheme().colors.lineSoft,
              flexShrink: 0,
            }}
          >
            <If when={showPermissionScope()}>
              <Text
                testID="approval-grant-scope-label"
                style={{
                  ...resolveSecondaryTextStyle(useResolvedTheme()),
                  color: useResolvedTheme().colors.secondary,
                }}
              >
                {tr('Allow exactly these paths and network destinations for:')}
              </Text>
            </If>
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                alignItems: 'center',
                rowGap: 10,
                columnGap: 12,
                minWidth: 0,
              }}
            >
              <If when={showPermissionScope()}>
                <View testID="approval-grant-scope" style={{ maxWidth: '100%', minWidth: 0 }}>
                  <SegmentedControl<PermissionScope>
                    size="md"
                    accessibilityLabel={tr(
                      'Allow exactly these paths and network destinations for:',
                    )}
                    value={scope()}
                    disabled={blocked()}
                    options={permissionScopeOptions()}
                    onChange={(value) => chooseScope({ sessionId, requestId, value })}
                    style={{ maxWidth: '100%' }}
                    segmentStyle={{ flexShrink: 1, minWidth: 0 }}
                    textStyle={{ flexShrink: 1, minWidth: 0, textOverflow: 'ellipsis' }}
                  />
                </View>
              </If>
              <View
                style={{
                  ...(showPermissionScope() ? { flexShrink: 0 } : { flex: 1 }),
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  alignItems: 'center',
                  justifyContent: 'flex-end',
                  gap: 8,
                  marginLeft: 'auto',
                }}
              >
                <If when={!record()?.outcome && humanHandoverRequest()}>
                  <InteractionAction
                    testID="human-handover-cancel"
                    label={tr('Cancel')}
                    tooltip={shortcut(tr('Cancel'), 'd')}
                    disabled={blocked()}
                    onPress={answerBinding(denialAnswer())}
                  />
                  <InteractionAction
                    testID="human-handover-confirm"
                    primary
                    label={busy() ? tr('Recording answer…') : tr('Done')}
                    tooltip={shortcut(tr('Done'), 'mod+enter')}
                    disabled={blocked()}
                    onPress={answerBinding(submissionAnswer())}
                  />
                </If>
                <If when={request()?.kind === 'form' && !record()?.outcome}>
                  <InteractionAction
                    label={tr('Cancel request')}
                    disabled={blocked()}
                    onPress={answerBinding({ kind: 'form', action: 'cancel' })}
                  />
                  <InteractionAction
                    label={tr('Decline')}
                    tooltip={tr('Decline · D')}
                    disabled={blocked()}
                    onPress={answerBinding(denialAnswer())}
                  />
                </If>
                <If
                  when={
                    !record()?.outcome &&
                    (sessionApprovalRequest() ||
                      approvalRequest() ||
                      permissionsRequest() ||
                      (capabilityRequest() && computerCapability(capabilityRequest()!)))
                  }
                >
                  <InteractionAction
                    label={sessionApprovalRequest() ? tr('Deny child decision') : tr('Deny')}
                    tooltip={
                      sessionApprovalRequest()
                        ? shortcut(tr('Deny child decision'), 'd')
                        : tr('Deny · D')
                    }
                    disabled={blocked()}
                    onPress={answerBinding(denialAnswer())}
                  />
                </If>
                <If
                  when={
                    !record()?.outcome &&
                    (sessionApprovalRequest() ||
                      approvalRequest() ||
                      permissionsRequest() ||
                      formRequest() ||
                      (capabilityRequest() && computerCapability(capabilityRequest()!)))
                  }
                >
                  <InteractionAction
                    primary
                    tooltip={
                      sessionApprovalRequest()
                        ? shortcut(tr('Approve child decision'), 'mod+enter')
                        : request()?.kind === 'form'
                          ? shortcut(tr('Submit form'), 'mod+enter')
                          : shortcut(tr('Allow'), 'mod+enter')
                    }
                    label={
                      busy()
                        ? tr('Recording answer…')
                        : sessionApprovalRequest()
                          ? tr('Approve child decision')
                          : request()?.kind === 'form'
                            ? tr('Submit form')
                            : tr('Allow')
                    }
                    disabled={
                      blocked() ||
                      (request()?.kind === 'session_approval' && !sessionApprovalReady()) ||
                      (request()?.kind === 'form' && !form().answer) ||
                      (request()?.kind === 'service_approval' &&
                        (!completeArguments() || argumentBusy() || !!argumentError()))
                    }
                    onPress={answerBinding(submissionAnswer())}
                  />
                </If>
              </View>
            </View>
          </View>
        </If>
      </View>
    </View>
  );
}
