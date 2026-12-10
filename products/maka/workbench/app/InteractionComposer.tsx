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
import { actionFocusStyle, Button, lineWidth, radius, textTooltip, fontWeights } from './ui';
import {
  createText,
  UiError,
  errorText,
  renderText,
  type UiText,
  message as uiMessage,
} from './text';
import { tr } from './locale';
import { cleanup, computed, effect, inputAction, platform, signal, Scroll, Text, View } from 'nsh';
import { Input } from 'nsh/base';
import type { ViewRef } from 'nsh';
import { useHost } from './host';
import { hasOpenModalSurface } from './ModalDialog';
import type { RootClient } from './rootClient';
import { keymap } from 'nsh';
import { windowSize } from 'nsh';

import type {
  InteractionAnswer,
  AgentInteractionRespond,
  AgentInteractionResult,
  HistoryRowAddress,
  InteractionOutcome,
  InteractionQuestion,
  InteractionRecord,
  InteractionRequest,
  PermissionScope,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  bodyTextStyle,
  C,
  captionTextStyle,
  codeTextStyle,
  compact,
  controlDisabledStyle,
  cardFocusStyle,
  controlStyle,
  inputBorderRadius,
  inputTextStyle,
  layered,
  sheetStyle,
  shortcut,
} from './ui';
import { ChoiceIndicator } from './ChoiceIndicator';
import { Icon } from './Icon';
import { CapabilityRequest, computerCapability } from './CapabilityRequest';
import { SessionApprovalRequest, interactionPermissions } from './SessionApprovalRequest';
import { FormRequest } from './FormRequest';
import { ComputerAppRequest } from './ComputerAppRequest';
import { SystemPermissionRequest } from './SystemPermissionRequest';
import { computerAppOptions } from './interaction-computer-app';
import { formatQuickToolsApprovalRows, parseSettingsApprovalChanges } from './settingsApprovalDiff';
import { getQuickToolsAgentBridge } from './quickToolsSettingsBus';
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
  selected?: boolean;
  primary?: boolean;
  kind?: 'radio';
  icon?: 'refresh';
  iconOnly?: boolean;
  tooltip?: string;
}) {
  const primaryFill = () => Boolean(props.primary && !props.disabled);
  const terminalDisabled = () => platform.idiom === 'terminal' && Boolean(props.disabled);
  return (
    <Button
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      disabled={props.disabled}
      selected={props.selected}
      onPress={props.onPress}
      tooltip={textTooltip(() => props.tooltip)}
      style={{
        ...controlStyle(),
        minWidth: 32,
        paddingHorizontal: props.iconOnly ? 8 : 12,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 8,
        backgroundColor: primaryFill()
          ? C.action
          : props.selected
            ? layered(C.card, 'selected')
            : C.card,
      }}
      surface={props.primary ? 'action' : 'filled'}
      fill={C.card}
      focusVisibleStyle={props.primary ? actionFocusStyle() : cardFocusStyle()}
    >
      <If when={props.kind}>
        <ChoiceIndicator kind="radio" checked={!!props.selected} disabled={props.disabled} />
      </If>
      <If when={props.icon}>
        <Icon
          name={props.icon!}
          color={primaryFill() ? C.onAction : terminalDisabled() ? C.muted : C.secondary}
        />
      </If>
      <If when={!props.iconOnly}>
        <Text
          style={{
            ...bodyTextStyle,
            flexShrink: 1,
            color: primaryFill() ? C.onAction : terminalDisabled() ? C.muted : C.text,
            fontWeight: props.primary ? fontWeights.medium : fontWeights.regular,
          }}
        >
          {props.label}
        </Text>
      </If>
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
  if (outcome.kind === 'quick_tools_settings_result') {
    const result = outcome.result;
    if (result.status === 'applied') return uiMessage('Quick tools settings updated');
    if (result.status === 'conflict')
      return uiMessage('Not applied · Quick tools settings changed locally before confirmation');
    if (result.status === 'shortcut_failed')
      return uiMessage('Not applied · Could not register shortcut ({shortcut})', {
        shortcut: result.failures.map((item) => keymap.label(item.shortcut)).join(', '),
      });
    return uiMessage('Quick tools changes declined');
  }
  if (outcome.kind === 'computer_app_decision')
    return outcome.decision === 'deny'
      ? uiMessage('Application access denied')
      : uiMessage('Application access allowed · {scope}', {
          scope: uiMessage(
            outcome.decision === 'once'
              ? 'This call'
              : outcome.decision === 'session'
                ? 'This session'
                : 'Always',
          ),
        });
  return uiMessage('Request closed · {reason}', { reason: outcome.reason.replaceAll('_', ' ') });
}

export function InteractionComposer({
  sessionId,
  requestId,
  control,
  focusComposer,
  confirming,
  openBeside,
  root,
}: {
  sessionId: string;
  requestId: string;
  control: InteractionControl;
  focusComposer(): void;
  confirming(): boolean;
  openBeside?: (sessionId: string) => void;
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
  const answers = signal<Array<{ other: boolean; value: string | null | undefined }>>([]);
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
  const sessionApprovalReady = () => {
    const current = child();
    return (
      !!current &&
      !current.outcome &&
      (current.request.kind !== 'service_approval' ||
        (completeArguments() && !argumentBusy() && !argumentError()))
    );
  };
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
  const computerAppRequest = () => {
    const current = request();
    return current?.kind === 'computer_app' ? current : null;
  };
  const systemPermissionRequest = () => {
    const current = request();
    return current?.kind === 'system_permission' ? current : null;
  };
  const quickToolsRequest = () => {
    const current = request();
    return current?.kind === 'quick_tools_settings' ? current : null;
  };
  const quickToolsCanApplyHere = () => {
    const current = quickToolsRequest();
    if (!current) return false;
    const bridge = getQuickToolsAgentBridge();
    return Boolean(bridge && bridge.clientId === current.clientId);
  };
  const quickToolsChanges = computed(() => {
    const current = quickToolsRequest();
    if (!current) return null;
    return formatQuickToolsApprovalRows(current.changes, {
      translate: (key, values) => tr(key as Parameters<typeof tr>[0], values),
      formatShortcut: (value) => keymap.label(value),
    });
  });
  // A cancel answer has a kind of its own; it applies to its request kind.
  const cancels = (answer: InteractionAnswer) =>
    (answer.kind === 'computer_app_cancel' && !!computerAppRequest()) ||
    (answer.kind === 'system_permission_cancel' && !!systemPermissionRequest());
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
    formRequest() ||
    capabilityRequest() ||
    computerAppRequest() ||
    systemPermissionRequest()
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
  const questionReady = () =>
    questionRequest() !== null &&
    answers().length === questionRequest()!.questions.length &&
    answers().every(
      (part) => part.value === null || (typeof part.value === 'string' && !!part.value.trim()),
    );
  const choose = (index: number, value: string | null | undefined, other = false) => {
    if (!blocked())
      answers.update((current) =>
        current.map((part, i) => (i === index ? { other, value } : part)),
      );
  };
  const chooseRendered = (
    choice: InteractionOwner & {
      index: number;
      questionJSON: string;
      value: string | null;
      other: boolean;
    },
  ) => {
    if (
      !ownsAction(choice) ||
      !questionRequest() ||
      JSON.stringify(questionRequest()!.questions[choice.index]) !== choice.questionJSON
    )
      return;
    choose(choice.index, choice.value, choice.other);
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
  const refreshRendered = (owner: InteractionOwner) => {
    if (ownsAction(owner)) void refresh();
  };
  const respond = async (answer: InteractionAnswer) => {
    if (blocked() || (answer.kind !== request()?.kind && !cancels(answer))) return;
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
    } else if (current.kind === 'computer_app') {
      return { kind: 'computer_app', decision: 'session' };
    }
    return null;
  };
  const confirmQuickTools = async () => {
    const current = quickToolsRequest();
    if (!current || blocked()) return;
    const bridge = getQuickToolsAgentBridge();
    if (!bridge || bridge.clientId !== current.clientId) {
      error.set(
        uiMessage('Confirm this change in the Maka desktop app where quick tools are running.'),
      );
      return;
    }
    phase.set('responding');
    error.set('');
    let answerResult;
    try {
      answerResult = await bridge.applyFromConfirmation(current);
    } catch (reason) {
      if (alive) {
        error.set(errorText(reason, 'Could not submit the answer.'));
        phase.set('idle');
      }
      return;
    }
    if (!alive) return;
    phase.set('idle');
    await respond({ kind: 'quick_tools_settings', result: answerResult });
  };
  const confirmQuickToolsRendered = (owner: InteractionOwner & { requestJSON: string | null }) => {
    if (!ownsAction(owner) || blocked()) return;
    if (owner.requestJSON !== responseIdentity()) return;
    void confirmQuickTools();
  };
  const submit = () => {
    if (blocked()) return;
    if (quickToolsRequest()) {
      if (quickToolsCanApplyHere()) void confirmQuickTools();
      return;
    }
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
    if (kind === 'computer_app') return { kind, decision: 'deny' };
    if (kind === 'quick_tools_settings')
      return { kind: 'quick_tools_settings', result: { status: 'rejected' } };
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
    if (!answer || (answer.kind !== request()?.kind && !cancels(answer))) return;
    if (answer.kind === 'question' && rendered.questionsJSON !== questionIdentity()) return;
    if (answer.kind === 'service_approval' && rendered.sourceJSON !== sourceIdentity()) return;
    if (
      [
        'session_approval',
        'form',
        'client_capability',
        'computer_app',
        'computer_app_cancel',
        'system_permission_cancel',
        'quick_tools_settings',
      ].includes(answer.kind) &&
      rendered.requestJSON !== responseIdentity()
    )
      return;
    if (
      answer.kind === 'computer_app' &&
      !computerAppOptions(computerAppRequest()!).some(
        (option) => JSON.stringify(option.answer) === rendered.answerJSON,
      )
    )
      return;
    if (
      ((answer.kind === 'session_approval' && answer.decision === 'allow') ||
        answer.kind === 'question' ||
        (answer.kind === 'permissions' && answer.decision.decision === 'allow') ||
        (answer.kind === 'form' && answer.action === 'accept') ||
        (answer.kind === 'client_capability' && answer.decision === 'allow') ||
        (answer.kind === 'service_approval' && answer.decision === 'allow')) &&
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
            : tr('Review tool call'),
          permissions: tr('Review additional access'),
          question: tr('A question for you'),
          form: tr('Form request'),
          client_capability: tr('Capability request'),
          computer_app: tr('Application access request'),
          system_permission: tr('System permission request'),
          quick_tools_settings: tr('Review quick tools changes'),
        }[current.kind]
      : tr('Review request');
  };
  return (
    <View
      focusable
      onFocusIn={() => focused.set(true)}
      onFocusOut={() => focused.set(false)}
      accessibilityLabel={tr('Pending request')}
      style={{
        minHeight: 0,
        flexShrink: 1,
        paddingBottom: 8,
      }}
    >
      <View
        style={{
          minHeight: 0,
          flexShrink: 1,
          ...sheetStyle(16),
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 12,
            paddingHorizontal: 16,
            paddingVertical: 12,
            borderBottomWidth: 1,
            borderBottomColor: C.lineSoft,
            flexShrink: 0,
          }}
        >
          <If
            when={
              sessionApprovalRequest() ||
              approvalRequest() ||
              permissionsRequest() ||
              capabilityRequest()
            }
          >
            <Icon name="shield" color={C.secondary} />
          </If>
          <Text
            style={{ ...bodyTextStyle, flex: 1, color: C.text, fontWeight: fontWeights.semibold }}
          >
            {title()}
          </Text>
        </View>
        <Scroll
          accessibilityLabel={tr('Request content')}
          style={{ flexShrink: 1, minHeight: 0, maxHeight: 336 }}
          contentStyle={{ padding: 16, gap: 16 }}
        >
          <If when={!record()}>
            <Text style={{ ...bodyTextStyle, color: C.muted }}>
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
                  <Text style={{ ...bodyTextStyle, color: C.secondary }}>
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
                        { ...bodyTextStyle, color: C.text, fontWeight: fontWeights.medium },
                        { userSelect: 'text' },
                      ]}
                    >
                      {approvalRequest()?.toolName}
                    </Text>
                    <If when={!settingsChanges()}>
                      <Text style={[{ ...codeTextStyle, color: C.muted }, { userSelect: 'text' }]}>
                        {`${approvalRequest()?.service}.${approvalRequest()?.method}`}
                      </Text>
                    </If>
                  </View>
                  <If when={settingsChanges()}>
                    <View
                      style={{
                        gap: 8,
                        padding: 12,
                        backgroundColor: C.panel,
                        borderRadius: radius(8),
                      }}
                    >
                      <Text style={{ ...captionTextStyle, color: C.muted }}>
                        {tr('Proposed changes')}
                      </Text>
                      <View style={{ gap: 8 }}>
                        <Each of={settingsChanges() ?? []} key={(item) => item.field}>
                          {(item) => (
                            <View style={{ gap: 2, minWidth: 0 }}>
                              <Text
                                style={[
                                  {
                                    ...codeTextStyle,
                                    color: C.text,
                                    fontWeight: fontWeights.medium,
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
                                      ...codeTextStyle,
                                      color: C.muted,
                                      flexShrink: 1,
                                      maxWidth: '100%',
                                    },
                                    { userSelect: 'text' },
                                  ]}
                                >
                                  {item().before}
                                </Text>
                                <Text style={{ ...captionTextStyle, color: C.muted }}>→</Text>
                                <Text
                                  style={[
                                    {
                                      ...codeTextStyle,
                                      color: C.text,
                                      fontWeight: fontWeights.medium,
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
                  <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                    {tr(
                      'Approve this original call only. This does not grant access to future calls.',
                    )}
                  </Text>
                  <View
                    style={{
                      gap: 8,
                      padding: 12,
                      backgroundColor: C.panel,
                      borderRadius: radius(8),
                    }}
                  >
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {tr('Original arguments')}
                    </Text>
                    <Text style={[{ ...codeTextStyle, color: C.text }, { userSelect: 'text' }]}>
                      {argumentsText()}
                    </Text>
                  </View>
                  <Text style={{ ...captionTextStyle, color: C.muted }}>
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
                    <Text style={{ ...bodyTextStyle, color: C.danger }}>{argumentError()}</Text>
                  </If>
                </If>
                <If when={detailRequest()?.kind === 'permissions'}>
                  <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
                    {permissionsRequest()?.request.reason}
                  </Text>
                  <If when={permissionsRequest()?.request.command}>
                    <View
                      style={{
                        gap: 8,
                        padding: 12,
                        backgroundColor: C.panel,
                        borderRadius: radius(8),
                      }}
                    >
                      <Text style={[{ ...codeTextStyle, color: C.text }, { userSelect: 'text' }]}>
                        {permissionsRequest()?.request.command?.command}
                      </Text>
                      <Text
                        style={[{ ...captionTextStyle, color: C.muted }, { userSelect: 'text' }]}
                      >
                        {tr('Working directory: {path}', {
                          path: permissionsRequest()?.request.command?.cwd ?? '',
                        })}
                      </Text>
                    </View>
                  </If>
                  <View style={{ gap: 8 }}>
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {tr('Requested access')}
                    </Text>
                    <Text style={[{ ...bodyTextStyle, color: C.text }, { userSelect: 'text' }]}>
                      {permissionsRequest()
                        ? interactionPermissions(permissionsRequest()!.request.permissions)
                        : ''}
                    </Text>
                  </View>
                  <If when={!sessionApprovalRequest()}>
                    <View style={{ gap: 8 }}>
                      <Text style={{ ...bodyTextStyle, color: C.secondary }}>
                        {tr('Allow exactly these paths and network destinations for:')}
                      </Text>
                      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                        <Each
                          of={
                            permissionsRequest()?.toolUseId === null
                              ? ['run', 'session']
                              : ['once', 'run', 'session']
                          }
                        >
                          {(duration) => (
                            <InteractionAction
                              label={
                                duration() === 'once'
                                  ? tr('This call')
                                  : duration() === 'run'
                                    ? tr('This run')
                                    : tr('This session')
                              }
                              kind="radio"
                              disabled={blocked()}
                              selected={scope() === duration()}
                              onPress={inputAction(chooseScope, {
                                sessionId,
                                requestId,
                                value: duration() as PermissionScope,
                              })}
                            />
                          )}
                        </Each>
                      </View>
                    </View>
                  </If>
                </If>
                <If when={request()?.kind === 'question'}>
                  <Each<InteractionQuestion> of={questionRequest()?.questions ?? []} key="index">
                    {(question, index) => (
                      <View style={{ gap: 8 }}>
                        <Text
                          style={[
                            { ...bodyTextStyle, color: C.text, fontWeight: fontWeights.medium },
                            { userSelect: 'text' },
                          ]}
                        >{`${index() + 1}. ${question().question}`}</Text>
                        <Each of={question().options} key="index">
                          {(option) => (
                            <Button
                              accessibilityLabel={`${option().label} · ${index() + 1}. ${question().question}`}
                              disabled={blocked()}
                              selected={answers()[index()]?.value === option().label}
                              onPress={inputAction(chooseRendered, {
                                sessionId,
                                requestId,
                                index: index(),
                                questionJSON: JSON.stringify(question()),
                                value: option().label,
                                other: false,
                              })}
                              style={{
                                ...controlStyle(),
                                flexDirection: 'row',
                                alignItems: 'flex-start',
                                justifyContent: 'flex-start',
                                gap: 12,
                                backgroundColor:
                                  answers()[index()]?.value === option().label
                                    ? layered(C.card, 'selected')
                                    : C.card,
                              }}
                              surface="filled"
                              fill={C.card}
                              focusVisibleStyle={cardFocusStyle()}
                              disabledStyle={controlDisabledStyle}
                            >
                              {/* As tall as the label's line, so the mark centres on it. */}
                              <View
                                style={{
                                  height: bodyTextStyle.lineHeight,
                                  justifyContent: 'center',
                                }}
                              >
                                <ChoiceIndicator
                                  kind="radio"
                                  checked={answers()[index()]?.value === option().label}
                                  disabled={blocked()}
                                />
                              </View>
                              <View
                                style={[
                                  { flex: 1, minWidth: 0, gap: 4 },
                                  { pointerEvents: 'none' },
                                ]}
                              >
                                <Text
                                  style={{ ...bodyTextStyle, color: blocked() ? C.muted : C.text }}
                                >
                                  {option().label}
                                </Text>
                                <If when={option().description}>
                                  <Text style={{ ...bodyTextStyle, color: C.muted }}>
                                    {option().description}
                                  </Text>
                                </If>
                              </View>
                            </Button>
                          )}
                        </Each>
                        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
                          <InteractionAction
                            label={tr('Other answer')}
                            accessibilityLabel={`${tr('Other answer {number}', { number: index() + 1 })} · ${question().question}`}
                            kind="radio"
                            disabled={blocked()}
                            selected={answers()[index()]?.other}
                            onPress={inputAction(chooseRendered, {
                              sessionId,
                              requestId,
                              index: index(),
                              questionJSON: JSON.stringify(question()),
                              value: '',
                              other: true,
                            })}
                          />
                          <InteractionAction
                            label={tr('Skip')}
                            accessibilityLabel={`${tr('Skip')} · ${index() + 1}. ${question().question}`}
                            kind="radio"
                            disabled={blocked()}
                            selected={answers()[index()]?.value === null}
                            onPress={inputAction(chooseRendered, {
                              sessionId,
                              requestId,
                              index: index(),
                              questionJSON: JSON.stringify(question()),
                              value: null,
                              other: false,
                            })}
                          />
                        </View>
                        <If when={answers()[index()]?.other}>
                          <Input
                            accessibilityLabel={tr('Other answer {number}', {
                              number: index() + 1,
                            })}
                            value={String(answers()[index()]?.value ?? '')}
                            readonly={blocked()}
                            placeholder={tr('Your answer')}
                            onChange={({ value }) => choose(index(), value, true)}
                            style={{
                              ...inputTextStyle,
                              placeholderColor: C.muted,
                              height: compact() ? 32 : 40,
                              paddingHorizontal: 12,
                              paddingVertical: compact() ? 4 : 8,
                              color: C.text,
                              backgroundColor: C.panel,
                              borderRadius: inputBorderRadius(),
                              borderWidth: lineWidth(),
                              borderColor: C.line,
                            }}
                            focusStyle={{ borderColor: C.accent }}
                          />
                        </If>
                      </View>
                    )}
                  </Each>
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
                <If when={quickToolsRequest()}>
                  <View
                    style={{
                      gap: 8,
                      padding: 12,
                      backgroundColor: C.panel,
                      borderRadius: radius(8),
                    }}
                  >
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {tr('Proposed changes')}
                    </Text>
                    <View style={{ gap: 10 }}>
                      <Each of={quickToolsChanges() ?? []} key={(item) => item.field}>
                        {(item) => (
                          <View style={{ gap: 3, minWidth: 0 }}>
                            <Text
                              style={[
                                {
                                  ...bodyTextStyle,
                                  color: C.text,
                                  fontWeight: fontWeights.medium,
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
                                    width: 10,
                                    height: 10,
                                    borderRadius: radius(999),
                                    backgroundColor: item().swatchBefore,
                                    borderWidth: lineWidth(),
                                    borderColor: C.line,
                                  }}
                                />
                              </If>
                              <Text
                                style={[
                                  {
                                    ...codeTextStyle,
                                    color: C.muted,
                                    flexShrink: 1,
                                    maxWidth: '100%',
                                  },
                                  { userSelect: 'text' },
                                ]}
                              >
                                {item().before}
                              </Text>
                              <Text style={{ ...captionTextStyle, color: C.muted }}>→</Text>
                              <If when={item().swatchAfter}>
                                <View
                                  style={{
                                    width: 10,
                                    height: 10,
                                    borderRadius: radius(999),
                                    backgroundColor: item().swatchAfter,
                                    borderWidth: lineWidth(),
                                    borderColor: C.line,
                                  }}
                                />
                              </If>
                              <Text
                                style={[
                                  {
                                    ...codeTextStyle,
                                    color: C.text,
                                    fontWeight: fontWeights.medium,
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
                  <Text
                    style={{
                      ...bodyTextStyle,
                      color: quickToolsCanApplyHere() ? C.secondary : C.warning,
                    }}
                  >
                    {quickToolsCanApplyHere()
                      ? tr('These changes will be saved locally on this device after you confirm.')
                      : tr(
                          'Confirm this change in the Maka desktop app where quick tools are running.',
                        )}
                  </Text>
                </If>
                <If when={request()?.kind === 'client_capability'}>
                  <CapabilityRequest request={capabilityRequest()!} sessionId={sessionId} />
                </If>
                <If when={computerAppRequest()}>
                  <ComputerAppRequest request={computerAppRequest()!} />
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
              </View>
            }
          >
            <View style={{ gap: 8 }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Icon name="check" color={C.accentText} />
                <Text
                  style={[
                    {
                      ...bodyTextStyle,
                      flex: 1,
                      minWidth: 0,
                      color: C.text,
                      fontWeight: fontWeights.medium,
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
            <Text style={[{ ...bodyTextStyle, color: C.danger }, { userSelect: 'text' }]}>
              {error()}
            </Text>
          </If>
          <If when={uncertain() && !record()?.outcome && !error()}>
            <Text style={{ ...bodyTextStyle, color: C.muted }}>
              {tr('Checking whether your answer was received…')}
            </Text>
          </If>
          <If when={request()?.kind === 'question' && !record()?.outcome && !questionReady()}>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {tr('Choose an option, write another answer, or skip each question.')}
            </Text>
          </If>
          <If when={record() && !record()!.outcome && !pending() && !loading()}>
            <Text style={{ ...bodyTextStyle, color: C.warning }}>
              {tr(
                'This request is no longer listed as pending. Refresh to read its canonical outcome.',
              )}
            </Text>
          </If>
        </Scroll>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            padding: 12,
            borderTopWidth: 1,
            borderTopColor: C.lineSoft,
            flexShrink: 0,
          }}
        >
          <InteractionAction
            label={tr('Refresh status')}
            icon="refresh"
            iconOnly={windowSize().width < 720}
            tooltip={shortcut(tr('Refresh status'), 'mod+r')}
            disabled={loading() || busy()}
            onPress={inputAction(refreshRendered, { sessionId, requestId })}
          />
          <View
            style={{
              flex: 1,
              flexDirection: 'row',
              flexWrap: 'wrap',
              justifyContent: 'flex-end',
              gap: 8,
            }}
          >
            <If when={computerAppRequest() && !record()?.outcome}>
              <InteractionAction
                label={tr('Cancel request')}
                disabled={blocked()}
                onPress={answerBinding({ kind: 'computer_app_cancel' })}
              />
              <Each of={computerAppOptions(computerAppRequest()!)}>
                {(option) => (
                  <InteractionAction
                    label={renderText(option().label)}
                    primary={option().answer.decision === 'session'}
                    disabled={blocked()}
                    onPress={answerBinding(option().answer)}
                  />
                )}
              </Each>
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
                  quickToolsRequest() ||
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
            <If when={!record()?.outcome && quickToolsRequest()}>
              <InteractionAction
                primary
                tooltip={shortcut(tr('Apply changes'), 'mod+enter')}
                label={busy() ? tr('Recording answer…') : tr('Apply changes')}
                disabled={blocked() || !quickToolsCanApplyHere()}
                onPress={inputAction(confirmQuickToolsRendered, {
                  sessionId,
                  requestId,
                  requestJSON: responseIdentity(),
                })}
              />
            </If>
            <If
              when={
                !record()?.outcome &&
                (sessionApprovalRequest() ||
                  approvalRequest() ||
                  permissionsRequest() ||
                  questionRequest() ||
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
                      : request()?.kind === 'question'
                        ? shortcut(tr('Submit answers'), 'mod+enter')
                        : shortcut(tr('Allow'), 'mod+enter')
                }
                label={
                  busy()
                    ? tr('Recording answer…')
                    : sessionApprovalRequest()
                      ? tr('Approve child decision')
                      : request()?.kind === 'form'
                        ? tr('Submit form')
                        : request()?.kind === 'question'
                          ? tr('Submit answers')
                          : tr('Allow')
                }
                disabled={
                  blocked() ||
                  (request()?.kind === 'session_approval' && !sessionApprovalReady()) ||
                  (request()?.kind === 'question' && !questionReady()) ||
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
    </View>
  );
}
